use super::*;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    rule_set: Vec<Set>,
    default_domain_resolver: Option<ResolverRef>,
    auto_detect_interface: bool,
    rules: Vec<RouteRule>,
    #[serde(rename = "final")]
    default: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Set {
    #[serde(rename = "type")]
    kind: String,
    tag: String,
    path: PathBuf,
    url: String,
    http_client: HttpClient,
    initial_path: Option<PathBuf>,
    update_interval: String,
}

#[derive(Default, Deserialize)]
struct HttpClient {
    detour: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RouteRule {
    action: String,
    server: Option<String>,
    strategy: String,
    outbound: Option<String>,
    #[serde(deserialize_with = "one_many")]
    sniffer: Vec<String>,
    timeout: String,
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
    inbound: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    domain: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    domain_suffix: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    domain_regex: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    ip_cidr: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    port: Vec<u16>,
    #[serde(deserialize_with = "one_many")]
    network: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    protocol: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    process_name: Vec<String>,
    #[serde(deserialize_with = "one_many")]
    rule_set: Vec<String>,
    clash_mode: String,
    ip_is_private: bool,
}

fn protocols(names: &[String]) -> Vec<Protocol> {
    names
        .iter()
        .map(|name| match name.as_str() {
            "tls" => Protocol::Tls,
            "dns" => Protocol::Dns,
            "http" => Protocol::Http,
            "quic" => Protocol::Quic,
            _ => unreachable!("checked by schema"),
        })
        .collect()
}

impl Predicate {
    fn native(self, p: &str) -> Result<Condition<Traffic>, ConfigError> {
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
            let prefixes = self
                .ip_cidr
                .iter()
                .enumerate()
                .map(|(i, cidr)| {
                    cidr.parse()
                        .or_else(|_| cidr.parse::<IpAddr>().map(IpNet::from))
                        .map_err(|_| error(format!("{p}/ip_cidr/{i}"), "invalid IP prefix"))
                })
                .collect::<Result<_, _>>()?;
            Condition::Match(Traffic {
                inbounds: self.inbound,
                domains: self.domain,
                domain_suffixes: self.domain_suffix,
                domain_regex: self.domain_regex,
                prefixes,
                private_ips: self.ip_is_private,
                ports: self.port,
                networks: self.network.iter().filter_map(|s| network(s)).collect(),
                protocols: protocols(&self.protocol),
                processes: self.process_name,
                rule_sets: self.rule_set,
                mode: mode(&self.clash_mode),
            })
        };
        Ok(if self.invert { !condition } else { condition })
    }
}

fn sniff_timeout(text: &str) -> Option<Duration> {
    if text.is_empty() || text == "0s" {
        return Some(Duration::ZERO);
    }
    let (n, unit) = split_duration(text)?;
    let ms = n.checked_mul(match unit {
        "ms" => 1,
        "s" => 1000,
        _ => return None,
    })?;
    (1..=10_000)
        .contains(&ms)
        .then(|| Duration::from_millis(ms))
}

impl RouteRule {
    fn native(self, p: &str) -> Result<Rule, ConfigError> {
        if self.action != "resolve" && (self.server.is_some() || !self.strategy.is_empty()) {
            return Err(error(
                format!("{p}/action"),
                "DNS lookup options require resolve",
            ));
        }
        if self.action != "sniff" && (!self.sniffer.is_empty() || !self.timeout.is_empty()) {
            return Err(error(
                format!("{p}/sniffer"),
                "sniffer or timeout requires sniff action",
            ));
        }
        if !matches!(self.action.as_str(), "" | "route") && self.outbound.is_some() {
            return Err(error(
                format!("{p}/outbound"),
                "this action has no outbound",
            ));
        }
        let action = match self.action.as_str() {
            "sniff" => Action::Sniff {
                protocols: protocols(&self.sniffer),
                timeout: sniff_timeout(&self.timeout)
                    .ok_or_else(|| error(format!("{p}/timeout"), "unsupported sniff timeout"))?,
            },
            "resolve" => Action::Resolve {
                server: self.server,
                strategy: strategy(&self.strategy),
            },
            "hijack-dns" => Action::HijackDns,
            "reject" => Action::Reject,
            _ => Action::Route(
                self.outbound
                    .ok_or_else(|| error(format!("{p}/outbound"), "unknown or missing outbound"))?,
            ),
        };
        Ok(Rule::new(self.predicate.native(p)?, action))
    }
}

fn interval(text: &str) -> Option<Duration> {
    if matches!(text, "" | "0s") {
        return Some(Duration::ZERO);
    }
    let (n, unit) = split_duration(text)?;
    let sec = n.checked_mul(match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    })?;
    (1..=31_536_000)
        .contains(&sec)
        .then(|| Duration::from_secs(sec))
}

impl Settings {
    pub(super) fn native(self) -> Result<Routing, ConfigError> {
        let rule_sets = self
            .rule_set
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                if s.kind == "local" {
                    Ok(RuleSet::Local {
                        tag: s.tag,
                        path: s.path,
                    })
                } else {
                    let update_interval = interval(&s.update_interval).ok_or_else(|| {
                        error(
                            format!("$/route/rule_set/{i}/update_interval"),
                            "unsupported rule-set interval",
                        )
                    })?;
                    Ok(RuleSet::Remote {
                        tag: s.tag,
                        url: s.url,
                        initial_path: s.initial_path,
                        detour: s.http_client.detour,
                        update_interval,
                    })
                }
            })
            .collect::<Result<_, ConfigError>>()?;
        Ok(Routing {
            rule_sets,
            default: self.default,
            auto_detect_interface: self.auto_detect_interface,
            default_domain_resolver: self.default_domain_resolver.map(Into::into),
            rules: self
                .rules
                .into_iter()
                .enumerate()
                .map(|(i, r)| r.native(&format!("$/route/rules/{i}")))
                .collect::<Result<_, _>>()?,
        })
    }
}
