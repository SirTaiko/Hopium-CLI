//! The JSON compatibility layer lives entirely in the command-line package.
//! Validate the document once, then translate it to the same typed API an
//! embedding application would call. No untyped object crosses that boundary.
mod dns;
pub(crate) mod json;
mod routing;
mod transport;

use hopium_core::{Config, ConfigError, Mode, options::*};
use jsonschema::error::ValidationErrorKind;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(test)]
const SCHEMA: &str = include_str!("../../doc/config.schema.json");
pub const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
#[jsonschema::validator(
    path = "doc/config.schema.json",
    methods = { is_valid = false, iter_errors = false, evaluate = false }
)]
struct ConfigSchema;

fn error(path: impl Into<String>, message: &'static str) -> ConfigError {
    ConfigError {
        path: path.into(),
        message,
    }
}

pub(crate) fn one_many<'de, T, D>(de: D) -> Result<Vec<T>, D::Error>
where
    T: DeserializeOwned,
    D: Deserializer<'de>,
{
    let v = Value::deserialize(de)?;
    if v.is_array() {
        serde_json::from_value(v).map_err(serde::de::Error::custom)
    } else {
        serde_json::from_value(v)
            .map(|v| vec![v])
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct Log {
    pub timestamp: bool,
    disabled: bool,
    level: String,
}

impl Log {
    pub fn level(&self) -> &str {
        if self.disabled {
            "off"
        } else if self.level.is_empty() {
            "info"
        } else {
            &self.level
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CacheFile {
    enabled: bool,
    store_fakeip: bool,
    path: Option<PathBuf>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Experimental {
    cache_file: CacheFile,
}

#[derive(Deserialize)]
struct ApiListener {
    listen: IpAddr,
    // JSON Schema permits integral numbers written as 8000.0 or 8e3.
    // Every integer in the port range is exactly representable by f64.
    listen_port: f64,
}

impl ApiListener {
    fn address(self) -> Result<SocketAddr, ConfigError> {
        if self.listen_port.fract() != 0.0 || !(1.0..=65535.0).contains(&self.listen_port) {
            return Err(error("$/services/0/listen_port", "invalid API port"));
        }
        Ok(SocketAddr::new(self.listen, self.listen_port as u16))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    services: Vec<ApiListener>,
    experimental: Experimental,
    optimisation: String,
    log: Log,
    dns: Option<dns::Settings>,
    inbounds: Vec<transport::Listener>,
    outbounds: Vec<transport::Exit>,
    route: routing::Settings,
}

/// Contains the original credentials. Never include a document in diagnostics.
pub(crate) struct Document {
    pub config: Config,
    pub json: Value,
    pub log: Log,
    pub api: Option<SocketAddr>,
    #[cfg(feature = "cli-api")]
    pub digest: [u8; 32],
}

impl Document {
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Self::parse_at(text, Path::new("."))
    }

    pub fn parse_at(text: &str, base: &Path) -> Result<Self, ConfigError> {
        let json = validated_json(text)?;
        let input: Input = serde_path_to_error::deserialize(&json)
            .map_err(|e| error(format!("$.{}", e.path()), "invalid typed field"))?;
        let api = input
            .services
            .into_iter()
            .next()
            .map(ApiListener::address)
            .transpose()?;
        let cache = input.experimental.cache_file;
        if cache.store_fakeip && !cfg!(feature = "fakeip") {
            return Err(error(
                "$/experimental/cache_file/store_fakeip",
                "FakeIP requires fakeip feature",
            ));
        }
        let intake: Vec<_> = input
            .inbounds
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| entry.intake(i))
            .collect();
        let mut config = ConfigBuilder {
            optimisation: if input.optimisation == "server" {
                Optimisation::Server
            } else {
                Optimisation::Client
            },
            inbounds: input
                .inbounds
                .into_iter()
                .enumerate()
                .map(|(i, item)| item.native(&format!("$/inbounds/{i}")))
                .collect::<Result<_, _>>()?,
            outbounds: input
                .outbounds
                .into_iter()
                .enumerate()
                .map(|(i, item)| item.native(&format!("$/outbounds/{i}")))
                .collect::<Result<_, _>>()?,
            routing: input.route.native()?,
            dns: input.dns.map(dns::Settings::native).transpose()?,
            cache: cache.enabled.then(|| Cache {
                path: cache.path.unwrap_or_else(|| "cache.db".into()),
                store_fakeip: cache.store_fakeip,
            }),
            reserved_tcp: api.into_iter().collect(),
        }
        .build_at(base)?;
        for (tag, enabled) in intake {
            config = config.with_hysteria2_parallel_intake(&tag, enabled)?;
        }
        #[cfg(feature = "cli-api")]
        let digest = {
            use sha2::{Digest, Sha256};
            Sha256::digest(text.as_bytes()).into()
        };
        Ok(Self {
            config,
            json,
            api,
            log: input.log,
            #[cfg(feature = "cli-api")]
            digest,
        })
    }
}

fn validated_json(json: &str) -> Result<Value, ConfigError> {
    if json.len() > MAX_CONFIG_BYTES {
        return Err(error("$", "configuration exceeds size limit"));
    }
    let value: Value = json::parse(json).map_err(|e| {
        error(
            format!("line {}, column {}", e.line(), e.column()),
            "invalid JSON or duplicate member",
        )
    })?;
    // Preserve the field path even if the schema's oneOf rejects
    // the entire object. In particular serde Option accepts null.
    for section in ["inbounds", "outbounds"] {
        if let Some(entries) = value.get(section).and_then(Value::as_array) {
            for (i, entry) in entries.iter().enumerate() {
                let Some(limit) = entry.get("quic_peer_limit") else {
                    continue;
                };
                if section != "inbounds"
                    || entry.get("type").and_then(Value::as_str) != Some("hysteria2")
                {
                    return Err(error(
                        format!("$/{section}/{i}/quic_peer_limit"),
                        "only valid on a Hysteria2 inbound",
                    ));
                }
                if !matches!(limit.as_u64(), Some(1..=65535)) {
                    return Err(error(
                        format!("$/{section}/{i}/quic_peer_limit"),
                        "expected an integer from 1 to 65535",
                    ));
                }
            }
        }
    }
    if let Some(inbounds) = value.get("inbounds").and_then(Value::as_array) {
        for (index, inbound) in inbounds.iter().enumerate() {
            if inbound.get("type").and_then(Value::as_str) == Some("tun")
                && inbound.get("stack").is_some()
            {
                return Err(error(
                    format!("$/inbounds/{index}/stack"),
                    "remove stack: TUN uses the built-in TCP/IP stack",
                ));
            }
        }
    }
    if let Err(e) = ConfigSchema::validate(&value) {
        let mut path = format!("${}", e.instance_path());
        let message = match e.kind() {
            ValidationErrorKind::AdditionalProperties { unexpected } => {
                if let Some(key) = unexpected.first() {
                    path.push('/');
                    path.push_str(&key.escape_default().to_string());
                }
                "unsupported field"
            }
            ValidationErrorKind::Required { property } => {
                path.push('/');
                path.push_str(property.as_str().unwrap_or("?"));
                "required field missing"
            }
            _ => "invalid or unsupported value",
        };
        return Err(error(path, message));
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResolverRef {
    Tag(String),
    Options {
        server: String,
        #[serde(default)]
        strategy: String,
    },
}

impl From<ResolverRef> for Resolver {
    fn from(value: ResolverRef) -> Self {
        match value {
            ResolverRef::Tag(tag) => Self::new(tag),
            ResolverRef::Options {
                server,
                strategy: s,
            } => Self {
                server,
                strategy: strategy(&s),
            },
        }
    }
}

// String choices below have already been checked by the compiled schema.
fn strategy(text: &str) -> Strategy {
    match text {
        "ipv4_only" => Strategy::Ipv4Only,
        "ipv6_only" => Strategy::Ipv6Only,
        "prefer_ipv4" => Strategy::PreferIpv4,
        "prefer_ipv6" => Strategy::PreferIpv6,
        _ => Strategy::Default,
    }
}

fn mode(text: &str) -> Option<Mode> {
    match text {
        "Rule" => Some(Mode::Rule),
        "Direct" => Some(Mode::Direct),
        _ => None,
    }
}

fn network(text: &str) -> Option<Network> {
    match text {
        "tcp" => Some(Network::Tcp),
        "udp" => Some(Network::Udp),
        _ => None,
    }
}

fn duration(text: &str, default: Duration) -> Option<Duration> {
    if text.is_empty() || text == "0s" {
        return Some(default);
    }
    let (value, unit) = split_duration(text)?;
    let ms = value.checked_mul(match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    })?;
    if ms == 0 {
        return Some(default);
    }
    (ms <= 31_536_000_000).then(|| Duration::from_millis(ms))
}

fn split_duration(text: &str) -> Option<(u64, &str)> {
    let (amount, unit) = text.split_at(text.find(|ch: char| !ch.is_ascii_digit())?);
    Some((amount.parse().ok()?, unit))
}

#[cfg(test)]
mod tests;
