use super::*;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    servers: Vec<Server>,
    rules: Vec<Rule>,
    #[serde(rename = "final")]
    default: String,
    direct_mode_server: String,
    strategy: String,
    disable_cache: bool,
    optimistic: Optimistic,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Optimistic {
    enabled: bool,
    timeout: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Server {
    #[serde(rename = "type")]
    kind: String,
    tag: String,
    server: String,
    server_port: u16,
    domain_resolver: Option<ResolverRef>,
    detour: Option<String>,
    tls: Tls,
    path: Option<String>,
    inet4_range: Option<Ipv4Net>,
    migration: Migration,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Migration {
    legacy_inet4_ranges: Vec<Ipv4Net>,
    reserve_inet4_ranges: Vec<Ipv4Net>,
    rotate_from: Option<Ipv4Net>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tls {
    server_name: String,
    #[serde(deserialize_with = "one_many")]
    certificate: Vec<String>,
    certificate_path: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Rule {
    action: String,
    server: String,
    #[serde(flatten)]
    predicate: Predicate,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Predicate {
    #[serde(rename = "type")]
    kind: String,
    mode: String,
    rules: Vec<Predicate>,
    invert: bool,
    #[serde(deserialize_with = "one_many")]
    domain_regex: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    domain: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    domain_suffix: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    query_type: Vec<String>,
    clash_mode: String,
}

impl Predicate {
    fn native(self, p: &str) -> Result<Condition<DnsMatch>, ConfigError> {
        let condition = if self.kind == "logical" {
            let rules = self
                .rules
                .into_iter()
                .enumerate()
                .map(|(i, r)| r.native(&format!("{p}/rules/{i}")))
                .collect::<Result<_, _>>()?;
            if self.mode == "and" {
                Condition::All(rules)
            } else {
                Condition::Any(rules)
            }
        } else {
            let query_types = self
                .query_type
                .iter()
                .map(|name| {
                    name.parse::<RecordType>()
                        .map_err(|_| error(format!("{p}/query_type"), "invalid record type"))
                })
                .collect::<Result<_, _>>()?;
            Condition::Match(DnsMatch {
                domains: self.domain,
                domain_suffixes: self.domain_suffix,
                domain_regex: self.domain_regex,
                mode: mode(&self.clash_mode),
                query_types,
            })
        };
        Ok(if self.invert { !condition } else { condition })
    }
}

impl Server {
    fn native(self, p: &str) -> Result<(String, DnsServer), ConfigError> {
        let remote = DnsEndpoint {
            endpoint: Endpoint::new(self.server, self.server_port),
            detour: self.detour,
            resolver: self.domain_resolver.map(Into::into),
        };
        let tls = ClientTls {
            server_name: self.tls.server_name,
            certificate: transport::pem(
                self.tls.certificate,
                self.tls.certificate_path,
                p,
                "certificate",
            )?,
        };
        let server = match self.kind.as_str() {
            "local" => DnsServer::Local,
            "tcp" => DnsServer::Tcp(remote),
            "udp" => DnsServer::Udp(remote),
            "tls" => DnsServer::Tls(remote, tls),
            "https" => DnsServer::Https {
                server: remote,
                tls,
                path: self.path.unwrap_or_else(|| "/dns-query".into()),
            },
            "fakeip" => DnsServer::FakeIp {
                range: self.inet4_range.ok_or_else(|| {
                    error(format!("{p}/inet4_range"), "FakeIP requires IPv4 pool")
                })?,
                migration: FakeIpMigration {
                    legacy_inet4_ranges: self.migration.legacy_inet4_ranges,
                    reserve_inet4_ranges: self.migration.reserve_inet4_ranges,
                    rotate_from: self.migration.rotate_from,
                },
            },
            _ => return Err(error(format!("{p}/type"), "unsupported DNS server")),
        };
        Ok((self.tag, server))
    }
}

impl Settings {
    pub(super) fn native(self) -> Result<Dns, ConfigError> {
        let window = duration(&self.optimistic.timeout, Duration::ZERO)
            .ok_or_else(|| error("$/dns/optimistic/timeout", "invalid cache duration"))?;
        let rules = self
            .rules
            .into_iter()
            .enumerate()
            .map(|(i, rule)| {
                let action = if rule.action == "predefined" {
                    DnsAction::NoData
                } else {
                    DnsAction::Route(rule.server)
                };
                Ok(DnsRule::new(
                    rule.predicate.native(&format!("$/dns/rules/{i}"))?,
                    action,
                ))
            })
            .collect::<Result<_, ConfigError>>()?;
        Ok(Dns {
            servers: self
                .servers
                .into_iter()
                .enumerate()
                .map(|(i, s)| s.native(&format!("$/dns/servers/{i}")))
                .collect::<Result<_, _>>()?,
            rules,
            default: self.default,
            direct_mode_server: self.direct_mode_server,
            strategy: strategy(&self.strategy),
            disable_cache: self.disable_cache,
            optimistic: self.optimistic.enabled.then_some(window),
        })
    }
}
