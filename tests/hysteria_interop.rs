//! Exercise both roles of the built Hopium CLI against an independent peer.
#![cfg(feature = "hysteria2-inbound")]

use serde_json::{Value, json};
use std::{
    env, fs, io,
    net::{Ipv4Addr, SocketAddr},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    time::{sleep, timeout},
};

struct Peer {
    child: Child,
    socks_port: u16,
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn set_ready_port(config: &mut Value, port: u16) {
    let inbounds = config["inbounds"].as_array_mut().unwrap();
    if let Some(socks) = inbounds.iter_mut().find(|i| i["type"] == "socks") {
        socks["listen_port"] = port.into();
    } else {
        inbounds
            .push(json!({"type":"socks","tag":"ready","listen":"127.0.0.1","listen_port":port}));
    }
}

async fn run(dir: &std::path::Path, bin: &std::path::Path, mut config: Value) -> Peer {
    config["log"] = json!({"level":"warn"});
    // Pick one TCP port per process, after the previous peer has
    // bound its listener. Two independent binds to :0 can reuse a port.
    let ready = free_tcp().await;
    set_ready_port(&mut config, ready);
    let path = dir.join(format!("config-{ready}.json"));
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut command = Command::new(bin);
    if config["inbounds"][0]["udp_parallel_intake"] == true {
        command.env("TOKIO_WORKER_THREADS", "4");
    }
    let mut peer = Peer {
        socks_port: ready,
        child: command
            .args(["run", "-c"])
            .arg(path)
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    };
    for _ in 0..200 {
        if TcpStream::connect((Ipv4Addr::LOCALHOST, ready))
            .await
            .is_ok()
        {
            return peer;
        }
        assert!(
            peer.child.try_wait().unwrap().is_none(),
            "peer exited during startup"
        );
        sleep(Duration::from_millis(20)).await;
    }
    panic!("peer startup deadline");
}

async fn free_tcp() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
async fn free_udp() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn echoes() -> (String, String) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addresses = (
        tcp.local_addr().unwrap().to_string(),
        udp.local_addr().unwrap().to_string(),
    );
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = tcp.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                tokio::io::copy(&mut read, &mut write).await.unwrap();
                write.shutdown().await.unwrap();
            });
        }
    });
    tokio::spawn(async move {
        let mut buf = vec![0; 65535];
        loop {
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            udp.send_to(&buf[..n], peer).await.unwrap();
        }
    });
    addresses
}

async fn verify_bulk(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    // Split to make sure the destination can apply backpressure on both legs.
    let payload: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
    let mut echo = vec![0; payload.len()];
    let (mut reader, mut writer) = tokio::io::split(&mut stream);
    let (written, read) = tokio::join!(writer.write_all(&payload), reader.read_exact(&mut echo));
    written.unwrap();
    read.unwrap();
    assert_eq!(payload, echo);
}

// A 128 KiB echo requires just over one second of transmission at the negotiated
// 1 Mbit/s. Allow burst and timer margin. The outer deadline also catches stalls.
async fn verify_fixed_rate(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
    let mut received = vec![0; payload.len()];
    let start = std::time::Instant::now();
    stream.write_all(&payload).await.unwrap();
    stream.read_exact(&mut received).await.unwrap();
    assert_eq!(received, payload);
    assert!(
        start.elapsed() >= Duration::from_millis(650),
        "negotiated fixed rate exceeded"
    );
}

async fn socks(port: u16, command: u8, addr: SocketAddr) -> (TcpStream, SocketAddr) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut ack = [0; 2];
    stream.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, [5, 0]);
    let std::net::IpAddr::V4(ip) = addr.ip() else {
        panic!("IPv4 fixture")
    };
    let mut req = vec![5, command, 0, 1];
    req.extend(ip.octets());
    req.extend(addr.port().to_be_bytes());
    stream.write_all(&req).await.unwrap();
    let mut reply = [0; 10];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply[..4], &[5, 0, 0, 1]);
    let ip = Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]);
    let port = u16::from_be_bytes([reply[8], reply[9]]);
    (stream, (ip, port).into())
}

async fn verify_socks(socks_port: u16, tcp_addr: String, udp_addr: String) {
    let (mut stream, _) = socks(socks_port, 1, tcp_addr.parse().unwrap()).await;
    stream.write_all(b"independent client").await.unwrap();
    let mut echo = [0; 18];
    stream.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"independent client");
    stream.shutdown().await.unwrap();
    assert_eq!(
        stream.read_u8().await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (_control, relay) = socks(socks_port, 3, "0.0.0.0:0".parse().unwrap()).await;
    let udp_addr = udp_addr.parse::<SocketAddr>().unwrap();
    let mut header = vec![0, 0, 0, 1, 127, 0, 0, 1];
    header.extend(udp_addr.port().to_be_bytes());
    for n in [19, 4096] {
        let mut datagram = header.clone();
        datagram.extend(vec![0x63; n]);
        socket.send_to(&datagram, relay).await.unwrap();
        let mut buf = vec![0; 65535];
        let (got, _) = socket.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..got], datagram);
    }
}

#[tokio::test]
#[ignore = "requires SING_BOX_BIN"]
async fn command_line_both_directions() {
    timeout(Duration::from_secs(30), exercise_binaries())
        .await
        .expect("interop deadline");
}

async fn exercise_binaries() {
    let reference =
        fs::canonicalize(env::var_os("SING_BOX_BIN").expect("set SING_BOX_BIN")).unwrap();
    let cli = std::path::PathBuf::from(env!("CARGO_BIN_EXE_hopium-cli"));
    let dir = tempfile::tempdir().unwrap();
    let pair = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    fs::write(dir.path().join("cert.pem"), pair.cert.pem()).unwrap();
    fs::write(dir.path().join("key.pem"), pair.signing_key.serialize_pem()).unwrap();
    let (tcp, udp) = echoes().await;
    for (client, server) in [(&cli, &reference), (&reference, &cli)] {
        let tunnel = free_udp().await;
        let mut server_config = json!({
            "inbounds":[{
                "type":"hysteria2", "tag":"hy", "listen":"127.0.0.1", "listen_port":tunnel,
                "users":[{"name":"lab", "password":"loopback-secret"}],
                "tls":{"enabled":true, "certificate_path":"cert.pem", "key_path":"key.pem"}
            }],
            "outbounds":[{"type":"direct", "tag":"direct"}],
            "route":{"final":"direct"}
        });
        // A valid port for the offline parser check. Lab::run assigns the
        // actual ephemeral port for each invocation.
        let mut client_config = json!({
            "inbounds":[{"type":"socks", "tag":"local", "listen":"127.0.0.1", "listen_port":1080}],
            "outbounds":[{
                "type":"hysteria2", "tag":"hy", "server":"127.0.0.1", "server_port":tunnel,
                "password":"loopback-secret",
                "tls":{"enabled":true,"server_name":"localhost","certificate_path":"cert.pem"}
            }],
            "route":{"final":"hy"}
        });
        let (bad_field, mut bad_config, field_path) = if client == &cli {
            (
                "outbounds",
                client_config.clone(),
                "$/outbounds/0/bbr_profile",
            )
        } else {
            (
                "inbounds",
                server_config.clone(),
                "$/inbounds/0/bbr_profile",
            )
        };
        bad_config[bad_field][0]["bbr_profile"] = "impossible".into();
        let bad_file = dir.path().join("bad-bbr.json");
        fs::write(&bad_file, serde_json::to_vec(&bad_config).unwrap()).unwrap();
        let result = Command::new(&cli)
            .args(["check", "-c"])
            .arg(bad_file)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(field_path));

        for name in ["", "conservative", "standard", "aggressive"] {
            server_config["inbounds"][0]["bbr_profile"] = name.into();
            client_config["outbounds"][0]["bbr_profile"] = name.into();
            let _server = run(dir.path(), server, server_config.clone()).await;
            let client_peer = run(dir.path(), client, client_config.clone()).await;
            let proxy = client_peer.socks_port;
            verify_socks(proxy, tcp.clone(), udp.clone()).await;
            let (stream, _) = socks(proxy, 1, tcp.parse().unwrap()).await;
            verify_bulk(stream).await;
        }
        #[cfg(target_os = "linux")]
        if server == &cli {
            let mut parallel = server_config.clone();
            let entry = &mut parallel["inbounds"][0];
            entry["udp_receive_thread"] = true.into();
            entry["udp_sockets"] = 4.into();
            entry["udp_parallel_intake"] = true.into();
            let _server = run(dir.path(), server, parallel).await;
            let peer = run(dir.path(), client, client_config.clone()).await;
            verify_socks(peer.socks_port, tcp.clone(), udp.clone()).await;
            let (stream, _) = socks(peer.socks_port, 1, tcp.parse().unwrap()).await;
            verify_bulk(stream).await;
        }
        // Exercise both binary config parsers and force a cap on the native sender.
        let outbound = &mut client_config["outbounds"][0];
        let inbound = &mut server_config["inbounds"][0];
        outbound["down_mbps"] = 10.into();
        if client == &cli {
            inbound["down_mbps"] = 1.into();
            inbound["ignore_client_bandwidth"] = true.into();
            outbound["up_mbps"] = 10.into();
        } else {
            inbound["up_mbps"] = 1.into();
        }
        let _server = run(dir.path(), server, server_config).await;
        let client_peer = run(dir.path(), client, client_config).await;
        let (stream, _) = socks(client_peer.socks_port, 1, tcp.parse().unwrap()).await;
        verify_fixed_rate(stream).await;
    }
}
