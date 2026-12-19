use super::*;
use hopium_core::vless::{
    parse_uuid,
    reality::{Browser, Reality},
};
use std::{collections::HashMap, net::Ipv4Addr};

#[derive(Deserialize, Default)]
#[serde(default)]
struct User {
    username: String,
    password: String,
    uuid: String,
    flow: String,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Handshake {
    server: String,
    server_port: u16,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct RealityKeys {
    public_key: String,
    #[serde(deserialize_with = "one_many")]
    short_id: Vec<String>,
    private_key: String,
    handshake: Handshake,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Utls {
    fingerprint: String,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Tls {
    reality: Option<RealityKeys>,
    utls: Utls,
    server_name: String,
    #[serde(deserialize_with = "one_many")]
    certificate: Vec<String>,
    certificate_path: Option<PathBuf>,
    #[serde(deserialize_with = "one_many")]
    key: Vec<String>,
    key_path: Option<PathBuf>,
}

pub(super) fn pem(
    inline: Vec<String>,
    path: Option<PathBuf>,
    p: &str,
    field: &str,
) -> Result<Option<Pem>, ConfigError> {
    match (inline.is_empty(), path) {
        (true, Some(path)) => Ok(Some(Pem::File(path))),
        (true, None) => Ok(None),
        (false, None) => Ok(Some(Pem::Inline(inline.join("\n")))),
        (false, Some(_)) => Err(error(
            format!("{p}/tls/{field}"),
            "choose inline PEM or file",
        )),
    }
}

#[derive(Deserialize)]
pub(super) struct Listener {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    tag: String,
    #[serde(default = "loopback")]
    listen: IpAddr,
    #[serde(default)]
    interface_name: String,
    #[serde(default)]
    auto_route: bool,
    #[serde(default)]
    auto_redirect: bool,
    #[serde(default)]
    strict_route: bool,
    #[serde(default)]
    dns_mode: String,
    #[serde(default, deserialize_with = "one_many")]
    dns_address: Vec<IpAddr>,
    #[serde(default, deserialize_with = "one_many")]
    route_address: Vec<IpNet>,
    #[serde(default, deserialize_with = "one_many")]
    route_exclude_address: Vec<IpNet>,
    #[serde(default)]
    iproute2_rule_index: u32,
    #[serde(default)]
    iproute2_table_index: u32,
    #[serde(default, deserialize_with = "one_many")]
    address: Vec<IpNet>,
    #[serde(default)]
    mtu: u16,
    #[serde(default)]
    listen_port: u16,
    #[serde(default)]
    up_mbps: u32,
    #[serde(default)]
    bbr_profile: String,
    #[serde(default)]
    down_mbps: u32,
    #[serde(default)]
    ignore_client_bandwidth: bool,
    #[serde(default)]
    stream_send_budget: Option<usize>,
    #[serde(default)]
    quic_peer_limit: Option<u16>,
    #[serde(default)]
    quic_stream_receive_window: Option<u32>,
    #[serde(default)]
    udp_sockets: Option<usize>,
    #[serde(default)]
    udp_receive_thread: Option<bool>,
    #[serde(default)]
    udp_parallel_intake: Option<bool>,
    #[serde(default)]
    udp_receive_buffer_size: Option<usize>,
    #[serde(default)]
    udp_send_buffer_size: Option<usize>,
    #[serde(default)]
    users: Vec<User>,
    #[serde(default)]
    tls: Tls,
}

fn loopback() -> IpAddr {
    Ipv4Addr::LOCALHOST.into()
}

impl Listener {
    // Config assigns the decimal index to an omitted tag. Keep the public
    // Hysteria2ListenerOptions literal compatible with pre-intake consumers.
    pub(super) fn intake(&self, index: usize) -> Option<(String, bool)> {
        let enabled = self.udp_parallel_intake?;
        let tag = if self.tag.is_empty() {
            index.to_string()
        } else {
            self.tag.clone()
        };
        Some((tag, enabled))
    }

    pub(super) fn native(self, p: &str) -> Result<(String, Inbound), ConfigError> {
        let listen = SocketAddr::new(self.listen, self.listen_port);
        let listener = match self.kind.as_str() {
            "socks" | "mixed" | "http" => Inbound::Proxy {
                protocol: match self.kind.as_str() {
                    "socks" => ProxyProtocol::Socks5,
                    "http" => ProxyProtocol::Http,
                    _ => ProxyProtocol::Mixed,
                },
                listen,
                users: self
                    .users
                    .into_iter()
                    .map(|u| Credentials {
                        username: u.username,
                        password: u.password,
                    })
                    .collect(),
            },
            "tun" => Inbound::Tun(Tun {
                interface_name: self.interface_name,
                address: self.address,
                mtu: self.mtu,
                auto_route: self.auto_route,
                strict_route: self.strict_route,
                auto_redirect: self.auto_redirect,
                dns_mode: match self.dns_mode.as_str() {
                    "hijack" => TunDns::Hijack,
                    "native" => TunDns::Native,
                    "disabled" => TunDns::Disabled,
                    _ => TunDns::Auto,
                },
                dns_address: self.dns_address,
                route_address: self.route_address,
                route_exclude_address: self.route_exclude_address,
                iproute2_rule_index: self.iproute2_rule_index,
                iproute2_table_index: self.iproute2_table_index,
            }),
            "vless" => {
                let reality = self.tls.reality.map(|keys| RealityServer {
                    server_name: self.tls.server_name,
                    handshake: Endpoint::new(keys.handshake.server, keys.handshake.server_port),
                    private_key: keys.private_key,
                    short_ids: keys.short_id,
                });
                let mut users = Vec::with_capacity(self.users.len());
                for (i, user) in self.users.into_iter().enumerate() {
                    if (user.flow == "xtls-rprx-vision") != reality.is_some() {
                        return Err(error(
                            format!("{p}/users/{i}/flow"),
                            "Vision flow requires REALITY on every user",
                        ));
                    }
                    users.push(
                        parse_uuid(&user.uuid)
                            .map_err(|_| error(format!("{p}/users/{i}/uuid"), "invalid UUID"))?,
                    );
                }
                Inbound::Vless(VlessServer {
                    listen,
                    users,
                    reality,
                })
            }
            "hysteria2" => {
                let certificate = pem(
                    self.tls.certificate,
                    self.tls.certificate_path,
                    p,
                    "certificate",
                )?
                .ok_or_else(|| error(format!("{p}/tls/certificate"), "required PEM missing"))?;
                let key = pem(self.tls.key, self.tls.key_path, p, "key")?
                    .ok_or_else(|| error(format!("{p}/tls/key"), "required PEM missing"))?;
                Inbound::Hysteria2(Hysteria2Server {
                    listen,
                    certificate,
                    key,
                    passwords: self.users.into_iter().map(|u| u.password).collect(),
                    options: Hysteria2ListenerOptions {
                        transport: Hysteria2Options {
                            up_mbps: self.up_mbps,
                            down_mbps: self.down_mbps,
                            bbr_profile: BbrProfile::parse(&self.bbr_profile).map_err(|_| {
                                error(format!("{p}/bbr_profile"), "invalid BBR profile")
                            })?,
                            quic_stream_receive_window: self.quic_stream_receive_window,
                            udp_receive_buffer_size: self.udp_receive_buffer_size,
                        },
                        ignore_client_bandwidth: self.ignore_client_bandwidth,
                        stream_send_budget: self.stream_send_budget,
                        quic_peer_limit: self.quic_peer_limit,
                        udp_sockets: self.udp_sockets,
                        udp_receive_thread: self.udp_receive_thread,
                        udp_send_buffer_size: self.udp_send_buffer_size,
                    },
                })
            }
            _ => return Err(error(format!("{p}/type"), "unsupported listener")),
        };
        Ok((self.tag, listener))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Exit {
    connect_timeout: String,
    tcp_keep_alive: String,
    tcp_keep_alive_interval: String,
    #[serde(rename = "type")]
    kind: String,
    tag: String,
    server: String,
    server_port: u16,
    domain_resolver: Option<ResolverRef>,
    username: String,
    password: String,
    uuid: String,
    tls: Tls,
    network: String,
    packet_encoding: Option<String>,
    flow: String,
    down_mbps: u32,
    up_mbps: u32,
    bbr_profile: String,
    udp_receive_buffer_size: Option<usize>,
    quic_receive_window: Option<u32>,
    quic_stream_receive_window: Option<u32>,
    fast_open: bool,
    outbounds: Vec<String>,
    default: String,
    interrupt_exist_connections: bool,
    url: String,
    interval: String,
    idle_timeout: String,
    tolerance: u16,
    probe_domain_resolvers: HashMap<String, ResolverRef>,
}

impl Exit {
    pub(super) fn native(self, p: &str) -> Result<(String, Outbound), ConfigError> {
        let mut tcp = TcpOptions::default();
        for (field, text, dest) in [
            ("connect_timeout", self.connect_timeout, &mut tcp.connect),
            ("tcp_keep_alive", self.tcp_keep_alive, &mut tcp.idle),
            (
                "tcp_keep_alive_interval",
                self.tcp_keep_alive_interval,
                &mut tcp.interval,
            ),
        ] {
            *dest = duration(&text, *dest)
                .ok_or_else(|| error(format!("{p}/{field}"), "invalid socket duration"))?;
        }
        let dial = DialOptions {
            resolver: self.domain_resolver.map(Into::into),
            tcp,
        };
        let endpoint = Endpoint::new(self.server, self.server_port);
        let outbound = match self.kind.as_str() {
            "direct" => Outbound::Direct(dial),
            "block" => Outbound::Block,
            "socks" => Outbound::Socks(SocksClient {
                endpoint,
                dial,
                credentials: (!self.username.is_empty() || !self.password.is_empty()).then_some(
                    Credentials {
                        username: self.username,
                        password: self.password,
                    },
                ),
            }),
            "selector" => Outbound::Selector(Selector {
                members: self.outbounds,
                default: self.default,
                interrupt_existing: self.interrupt_exist_connections,
            }),
            "urltest" => Outbound::UrlTest(UrlTest {
                members: self.outbounds,
                url: self.url,
                interrupt_existing: self.interrupt_exist_connections,
                interval: duration(&self.interval, Duration::ZERO)
                    .ok_or_else(|| error(format!("{p}/interval"), "invalid URL test option"))?,
                idle_timeout: duration(&self.idle_timeout, Duration::ZERO)
                    .ok_or_else(|| error(format!("{p}/idle_timeout"), "invalid URL test option"))?,
                tolerance: Duration::from_millis(self.tolerance.into()),
                resolvers: self
                    .probe_domain_resolvers
                    .into_iter()
                    .map(|(tag, r)| (tag, r.into()))
                    .collect(),
            }),
            "hysteria2" => Outbound::Hysteria2(Hysteria2Client {
                endpoint,
                password: self.password,
                tls: ClientTls {
                    server_name: self.tls.server_name,
                    certificate: pem(
                        self.tls.certificate,
                        self.tls.certificate_path,
                        p,
                        "certificate",
                    )?,
                },
                resolver: dial.resolver,
                transport: Hysteria2Options {
                    up_mbps: self.up_mbps,
                    down_mbps: self.down_mbps,
                    bbr_profile: BbrProfile::parse(&self.bbr_profile)
                        .map_err(|_| error(format!("{p}/bbr_profile"), "invalid BBR profile"))?,
                    quic_stream_receive_window: self.quic_stream_receive_window,
                    udp_receive_buffer_size: self.udp_receive_buffer_size,
                },
                quic_receive_window: self.quic_receive_window,
                fast_open: self.fast_open,
            }),
            "vless" => {
                let user = parse_uuid(&self.uuid)
                    .map_err(|_| error(format!("{p}/uuid"), "invalid UUID"))?;
                let mut reality = None;
                if let Some(keys) = self.tls.reality {
                    if self.flow != "xtls-rprx-vision" {
                        return Err(error(format!("{p}/flow"), "expected Vision flow"));
                    }
                    if self.packet_encoding.as_deref() == Some("") {
                        return Err(error(
                            format!("{p}/packet_encoding"),
                            "Vision UDP requires XUDP",
                        ));
                    }
                    let invalid = || error(format!("{p}/tls/reality"), "invalid REALITY settings");
                    let browser =
                        Browser::from_alias(&self.tls.utls.fingerprint).ok_or_else(invalid)?;
                    reality = Some(
                        Reality::new(
                            &self.tls.server_name,
                            &keys.public_key,
                            keys.short_id.first().map_or("", String::as_str),
                            browser,
                        )
                        .map_err(|_| invalid())?,
                    );
                } else if !self.flow.is_empty() || self.packet_encoding.as_deref() == Some("xudp") {
                    return Err(error(
                        format!("{p}/tls"),
                        "REALITY TLS required for Vision/XUDP",
                    ));
                } else if self.packet_encoding.is_none() && self.network != "tcp" {
                    return Err(error(
                        format!("{p}/packet_encoding"),
                        "default XUDP unavailable; explicit legacy encoding or TCP-only required",
                    ));
                }
                Outbound::Vless(VlessClient {
                    endpoint,
                    user,
                    dial,
                    network: network(&self.network),
                    reality,
                })
            }
            _ => return Err(error(format!("{p}/type"), "unsupported outbound")),
        };
        Ok((self.tag, outbound))
    }
}
