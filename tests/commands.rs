//! Exercise the executable through the same command line used by applications.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const BIN: &str = env!("CARGO_BIN_EXE_hopium-cli");

fn command(root: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn version_commands_and_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    for op in ["version", "--version"] {
        let out = command(dir.path(), &[op, "--name"]);
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            env!("CARGO_PKG_VERSION")
        );
    }
    let help = command(dir.path(), &["--help"]);
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("hopium-cli")
    );
    for args in [
        &["unknown"][..],
        &["check", "-c"],
        &["run", "--name"],
        &["check", "-C", "empty"],
    ] {
        assert!(!command(dir.path(), args).status.success());
    }
    fs::create_dir(dir.path().join("app")).unwrap();
    let source = json!({"inbounds":[{"type":"mixed"}]});
    fs::write(dir.path().join("app/config.json"), source.to_string()).unwrap();
    let out = command(dir.path(), &["check", "--directory", "app"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "configuration OK"
    );
    let out = command(dir.path(), &["-D", "app", "format"]);
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        source
    );
}

#[test]
fn file_and_directory_merge_retains_input_order_and_omitted_fields() {
    let dir = tempfile::tempdir().unwrap();
    let parts = dir.path().join("parts");
    fs::create_dir(&parts).unwrap();
    fs::write(
        dir.path().join("a.json"),
        r#"{"log":{"level":"warn"},"inbounds":[{"type":"mixed","tag":"first"}]}"#,
    )
    .unwrap();
    fs::write(
        parts.join("b.json"),
        r#"{"log":{"level":"error","timestamp":true},"outbounds":[{"type":"direct"}]}"#,
    )
    .unwrap();
    fs::write(
        parts.join("a.json"),
        r#"{"inbounds":[{"type":"http","tag":"second"}]}"#,
    )
    .unwrap();
    fs::write(parts.join("ignore.txt"), "not a document").unwrap();
    let out = command(
        dir.path(),
        &[
            "format",
            "--config-directory",
            "parts",
            "--config",
            "a.json",
        ],
    );
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({
            "log":{"level":"warn","timestamp":true},
            "inbounds":[{"type":"mixed","tag":"first"},{"type":"http","tag":"second"}],
            "outbounds":[{"type":"direct"}]
        })
    );
}

#[test]
fn invalid_inputs_are_bounded_and_do_not_echo_secret_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    for invalid in [
        r#"{"inbounds":[{"type":"socks","users":[{"username":"test","password":"redaction-test","password":"duplicate"}]}]}"#,
        r#"{"outbounds":[{"type":"direct","password":"redaction-test"}]}"#,
        r#"{"outbounds":[{"type":"socks","server":"127.0.0.1","server_port":80,"network":"tcp","password":"redaction-test"}]}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        for args in [&["check"][..], &["format", "-C", "."]] {
            let out = command(dir.path(), args);
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&out.stderr).contains("redaction-test"));
        }
    }
    fs::File::create(path)
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    assert!(!command(dir.path(), &["check"]).status.success());
}

#[test]
fn management_listener_requires_cli_feature() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = json!({"services":[{"type":"api","listen":"127.0.0.1","listen_port":8123,"secret":"fixture"}]});
    fs::write(dir.path().join("config.json"), cfg.to_string()).unwrap();
    let out = command(dir.path(), &["check"]);
    assert_eq!(out.status.success(), cfg!(feature = "cli-api"));
    #[cfg(not(feature = "cli-api"))]
    assert!(String::from_utf8_lossy(&out.stderr).contains("cli-api"));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        process::{Child, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    const TIMEOUT: Duration = Duration::from_secs(5);

    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    impl Process {
        fn signal(&self, signal: i32) {
            // The unreaped child owns its PID for the lifetime of Process.
            assert_eq!(unsafe { libc::kill(self.0.id() as libc::pid_t, signal) }, 0);
        }
    }

    fn accepts(proxy: SocketAddr, origin: SocketAddr) -> bool {
        let mut client = TcpStream::connect_timeout(&proxy, TIMEOUT).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        client
            .write_all(&[5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1])
            .unwrap();
        client.write_all(&origin.port().to_be_bytes()).unwrap();
        let mut reply = [0; 12];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..3], &[5, 0, 5]);
        reply[3] == 0
    }

    #[test]
    fn sighup_keeps_the_live_revision_on_parse_errors_and_restart_requests() {
        exercise_reload(false);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn vision_split_survives_reload_and_shuts_down_cleanly() {
        exercise_reload(true);
    }

    fn exercise_reload(split: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut cfg = json!({"inbounds":[{"type":"socks","listen_port":proxy.port()}]});
        fs::write(&path, cfg.to_string()).unwrap();
        let mut command = Command::new(BIN);
        if split {
            command
                .env("TOKIO_WORKER_THREADS", "6")
                .args(["--vision-relay-workers", "2"]);
        }
        let mut child = Process(
            command
                .current_dir(dir.path())
                .args(["run", "--disable-color"])
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stderr = child.0.stderr.take().unwrap();
        let (send, recv) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let expect = |message: &str| {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let line = recv
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|_| panic!("missing CLI event {message}"));
                if line.contains(message) {
                    break;
                }
            }
        };
        let reload = |text: &str, message: &str| {
            fs::write(&path, text).unwrap();
            child.signal(libc::SIGHUP);
            expect(message);
        };
        let active = || accepts(proxy, origin.local_addr().unwrap());
        if split {
            expect("Vision relay executor enabled primary=4 bulk=2");
        }
        expect("proxy ready");
        assert!(active());
        reload("{", "reload rejected");
        assert!(active());
        cfg["outbounds"] = json!([{"type":"block"}]);
        cfg["log"] = json!({"level":"error"});
        reload(&cfg.to_string(), "reload needs a restart");
        assert!(active());
        cfg.as_object_mut().unwrap().remove("log");
        reload(&cfg.to_string(), "configuration applied");
        assert!(!active());
        child.signal(libc::SIGTERM);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline, "CLI shutdown timed out");
            thread::sleep(Duration::from_millis(10));
        }
        reader.join().unwrap();
        TcpListener::bind(proxy).unwrap();
    }
}

#[test]
fn vision_worker_count_is_run_only_and_cannot_exhaust_primary() {
    let dir = tempfile::tempdir().unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cfg =
        json!({"inbounds":[{"type":"socks","listen_port":socket.local_addr().unwrap().port()}]});
    fs::write(dir.path().join("config.json"), cfg.to_string()).unwrap();
    let flag = "--vision-relay-workers";
    for args in [
        &["check", flag, "1"][..],
        &["format", flag, "1"],
        &["version", flag, "1"],
        &["run", flag],
        &["run", flag, "-3"],
        &["run", flag, "1", flag, "1"],
        &["run", flag, "0"],
        &["run", flag, "2"],
        &["run", flag, "3"],
    ] {
        let out = Command::new(BIN)
            .current_dir(dir.path())
            .env("TOKIO_WORKER_THREADS", "2")
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(flag),
            "{args:?}"
        );
    }
}
