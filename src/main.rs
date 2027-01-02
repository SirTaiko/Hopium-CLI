mod config;
#[cfg(feature = "cli-api")]
mod control_api;
mod input;
mod vision_runtime;

use config::{Document, MAX_CONFIG_BYTES, json};
use hopium_core::Engine;
use serde_json::Value;
#[cfg(feature = "cli-api")]
use std::sync::Arc;
use std::{
    io,
    path::{Path, PathBuf},
    process::ExitCode,
};

fn merge(previous: &mut Value, next: Value) -> io::Result<()> {
    match (previous, next) {
        (Value::Object(previous), Value::Object(next)) => {
            for (key, value) in next {
                match previous.entry(key) {
                    serde_json::map::Entry::Vacant(slot) => {
                        slot.insert(value);
                    }
                    serde_json::map::Entry::Occupied(mut slot) => merge(slot.get_mut(), value)?,
                }
            }
        }
        (Value::Object(_), _) => {
            return Err(io::Error::other(
                "cannot merge a non-object into a configuration object",
            ));
        }
        (Value::Array(previous), Value::Array(mut next)) => previous.append(&mut next),
        (Value::Array(previous), next) => previous.push(next),
        _ => {} // A scalar from the first file stays in force.
    }
    Ok(())
}

fn read_plan(
    files: &[PathBuf],
    directories: &[PathBuf],
) -> Result<Document, Box<dyn std::error::Error>> {
    let mut paths = files.to_vec();
    for directory in directories {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            if entry.path().extension().is_some_and(|ext| ext == "json")
                && !entry.file_type()?.is_dir()
            {
                paths.push(entry.path());
            }
        }
    }
    if paths.is_empty() {
        return Err("no JSON configuration files".into());
    }
    paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    let text = if let [path] = paths.as_slice() {
        String::from_utf8(input::read_regular_file(path, MAX_CONFIG_BYTES)?)?
    } else {
        let mut remaining = MAX_CONFIG_BYTES;
        let mut value = Value::Object(serde_json::Map::new());
        for path in paths {
            let contents = String::from_utf8(input::read_regular_file(&path, remaining)?)?;
            remaining -= contents.len();
            let next = json::parse(&contents).map_err(|e| {
                format!(
                    "invalid JSON or duplicate member in {} at line {}, column {}",
                    path.display(),
                    e.line(),
                    e.column()
                )
            })?;
            merge(&mut value, next)?;
        }
        serde_json::to_string(&value)?
    };
    let document = Document::parse(&text)?;
    #[cfg(not(feature = "cli-api"))]
    if document.api.is_some() {
        return Err("this executable was built without the cli-api feature".into());
    }
    Ok(document)
}

const USAGE: &str = "Usage: hopium-cli [--disable-color] [-D DIR] <check|format|run> [-c FILE] [-C DIR]\n       run accepts --vision-relay-workers N on Linux\n       hopium-cli version [--name]";
fn main() -> ExitCode {
    match command() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn command() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut op = "";
    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut working_directory = None;
    let mut no_color = false;
    let mut name_only = false;
    let mut relay_workers: Option<usize> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("--vision-relay-workers") if relay_workers.is_none() => {
                relay_workers = Some(
                    args.next()
                        .and_then(|s| s.to_str()?.parse().ok())
                        .ok_or(USAGE)?,
                );
            }
            Some("--disable-color") => no_color = true,
            Some("--config" | "-c") => files.push(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--config-directory" | "-C") => {
                directories.push(PathBuf::from(args.next().ok_or(USAGE)?));
            }
            Some("--directory" | "-D") => {
                working_directory = Some(PathBuf::from(args.next().ok_or(USAGE)?))
            }
            Some("--name" | "-n") => name_only = true,
            Some("--version" | "version") if op.is_empty() => op = "version",
            Some("check") if op.is_empty() => op = "check",
            Some("format") if op.is_empty() => op = "format",
            Some("run") if op.is_empty() => op = "run",
            _ => return Err(USAGE.into()),
        }
    }
    if relay_workers.is_some() && op != "run" {
        return Err(USAGE.into());
    }
    if op == "version" {
        if name_only {
            println!("{}", env!("CARGO_PKG_VERSION"));
        } else {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        }
        return Ok(());
    } else if op.is_empty() || name_only {
        return Err(USAGE.into());
    }
    if let Some(directory) = working_directory.as_deref() {
        std::fs::create_dir_all(directory)?;
        std::env::set_current_dir(directory)?;
    }
    if files.is_empty() && directories.is_empty() {
        files.push(Path::new("config.json").into());
    }
    let document = read_plan(&files, &directories)?;
    match op {
        "check" => println!("configuration OK"),
        "format" => println!("{}", serde_json::to_string_pretty(&document.json)?),
        "run" => {
            let mut runtime = tokio::runtime::Builder::new_multi_thread();
            if document.json["optimisation"].as_str() != Some("server") {
                if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
                    let available = std::thread::available_parallelism().map_or(1, usize::from);
                    runtime.worker_threads(available.min(2));
                }
                // mio clears the entire completion buffer on each Windows
                // poll. Limit the batch, leaving pending events in the OS.
                #[cfg(windows)]
                runtime.max_io_events_per_tick(64);
            }
            let bulk = vision_runtime::prepare(
                &mut runtime,
                relay_workers,
                document.json["optimisation"].as_str() == Some("server"),
            )?;
            let work = run(
                document,
                &files,
                &directories,
                no_color,
                bulk.as_ref().map(|b| b.handle()),
            );
            #[cfg(windows)]
            let work = hopium_core::with_windows_upload_timer(work);
            runtime.enable_all().build()?.block_on(work)?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

async fn run(
    document: Document,
    files: &[PathBuf],
    directories: &[PathBuf],
    no_color: bool,
    bulk: Option<&tokio::runtime::Handle>,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = vision_runtime::attach(document.config, bulk);
    let log = document.log;
    let level = log.level().parse::<tracing::level_filters::LevelFilter>()?;
    use tracing_subscriber::{Layer as _, prelude::*};
    let filter = tracing_subscriber::filter::Targets::new()
        .with_target("hopium_cli", level)
        .with_target("hopium_core", level)
        .with_target("quinn::setup", level)
        .with_target("hopium_hysteria2", level);
    let output = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let output = if no_color {
        output.with_ansi(false)
    } else {
        output
    };
    if log.timestamp {
        tracing_subscriber::registry()
            .with(output.with_filter(filter))
            .init();
    } else {
        tracing_subscriber::registry()
            .with(output.without_time().with_filter(filter))
            .init();
    }
    if let Some(relay) = bulk {
        tracing::info!(
            primary = tokio::runtime::Handle::current().metrics().num_workers(),
            bulk = relay.metrics().num_workers(),
            "Vision relay executor enabled"
        );
    }
    #[cfg(feature = "cli-api")]
    let (engine, api) = {
        let source = (files.len() == 1 && directories.is_empty()).then(|| files[0].as_path());
        let api = control_api::Prepared::bind(document.api, &document.json, &log, source).await?;
        let control = control_api::initial_control(&document.json);
        let engine = Arc::new(Engine::start_controlled(cfg, control).await?);
        let api = api.map(|api| api.start(engine.clone(), document.digest, bulk.cloned()));
        (engine, api)
    };
    #[cfg(not(feature = "cli-api"))]
    let engine = Engine::start(cfg).await?;
    drop(document.json);
    let result = supervise(
        &engine,
        #[cfg(feature = "cli-api")]
        api.as_ref(),
        files,
        directories,
        log,
        bulk,
    )
    .await;
    engine.shutdown().await;
    #[cfg(feature = "cli-api")]
    if let Some(api) = api {
        api.stop().await?;
    }
    result
}

// The engine publishes one entry per permanently lost socket. Its bindings
// cannot change on reload. TUN has its own engine-wide stop path, and the
// management service is independent of traffic admission.
struct TrafficInputs {
    total: usize,
    failures: tokio::sync::watch::Receiver<Vec<(String, io::ErrorKind)>>,
}

impl TrafficInputs {
    fn new(
        sockets: usize,
        tuns: usize,
        failures: tokio::sync::watch::Receiver<Vec<(String, io::ErrorKind)>>,
    ) -> Self {
        Self {
            total: sockets + tuns,
            failures,
        }
    }

    fn lost_all(&self) -> bool {
        self.total != 0 && self.failures.borrow().len() >= self.total
    }

    async fn wait_for_loss(&mut self) {
        while !self.lost_all() {
            // The engine owns the sender throughout supervision.
            if self.failures.changed().await.is_err() {
                break;
            }
        }
    }
}

async fn supervise(
    engine: &Engine,
    #[cfg(feature = "cli-api")] api: Option<&control_api::Service>,
    files: &[PathBuf],
    directories: &[PathBuf],
    log: config::Log,
    bulk: Option<&tokio::runtime::Handle>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(unix))]
    let _ = (files, directories, log, bulk);
    #[cfg(all(not(unix), feature = "cli-api"))]
    let _ = api;
    // A caller can send SIGHUP or SIGTERM as soon as it sees "proxy ready".
    #[cfg(unix)]
    let (mut hup, mut term, mut interrupt) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::hangup())?,
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
        )
    };
    #[cfg(windows)]
    let (mut interrupt, mut control_break) = (
        tokio::signal::windows::ctrl_c()?,
        tokio::signal::windows::ctrl_break()?,
    );
    let mut inputs = TrafficInputs::new(
        engine.listeners().len(),
        engine.tun_interfaces().len(),
        engine.subscribe_listener_failures(),
    );
    const LOST: &str = "all traffic listeners stopped, restart required";
    if inputs.lost_all() {
        return Err(LOST.into());
    }
    let stopped = async {
        tokio::select! {
            _ = engine.wait_stopped() => "engine stopped unexpectedly",
            _ = inputs.wait_for_loss() => LOST,
        }
    };
    tokio::pin!(stopped);
    tracing::info!(
        listeners = engine.listeners().len(),
        workers = tokio::runtime::Handle::current().metrics().num_workers(),
        "proxy ready"
    );
    #[cfg(unix)]
    {
        let mut sample = tokio::time::interval(std::time::Duration::from_secs(30));
        sample.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                reason = &mut stopped => return Err(reason.into()),
                _=term.recv()=>break,
                _=interrupt.recv()=>break,
                _=sample.tick(), if tracing::enabled!(tracing::Level::DEBUG) => {
                    let runtime = tokio::runtime::Handle::current().metrics();
                    tracing::debug!(
                        connections = engine.status().connections,
                        tasks = runtime.num_alive_tasks(),
                        global_queue = runtime.global_queue_depth(),
                        "runtime sample"
                    );
                }
                _=hup.recv()=>match read_plan(files, directories){
                    Err(e)=>eprintln!("reload rejected: {e}"),
                    Ok(next) if next.log != log => eprintln!("reload needs a restart, previous revision active"),
                    Ok(next)=>{
                        #[cfg(feature = "cli-api")]
                        let result = if let Some(api) = api {
                            api.reload(next).await
                        } else if next.api.is_some() {
                            Ok(hopium_core::Apply::RestartRequired)
                        } else {
                            engine.apply(vision_runtime::attach(next.config, bulk)).await
                        };
                        #[cfg(not(feature = "cli-api"))]
                        let result = engine.apply(vision_runtime::attach(next.config, bulk)).await;
                        match result {
                            Ok(hopium_core::Apply::Applied(rev))=>tracing::info!(revision=rev,"configuration applied"),
                            Ok(hopium_core::Apply::RestartRequired)=>eprintln!("reload needs a restart, previous revision active"),
                            Err(_) if !engine.status().running => eprintln!("reload failed, engine stopped"),
                            Err(_)=>eprintln!("reload failed, previous revision active"),
                        }
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    {
        tokio::select! {
            reason = &mut stopped => return Err(reason.into()),
            _ = interrupt.recv() => {},
            _ = control_break.recv() => {},
        }
    }
    #[cfg(not(any(unix, windows)))]
    tokio::select! {reason = &mut stopped => return Err(reason.into()),result=tokio::signal::ctrl_c()=>result?};
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "cli-api")]
    use sha2::{Digest, Sha256};

    #[tokio::test]
    async fn late_subscription_detects_loss_before_readiness() {
        let failures = tokio::sync::watch::Sender::new(Vec::new());
        failures.send_modify(|f| f.push(("only".to_owned(), io::ErrorKind::BrokenPipe)));
        let mut inputs = TrafficInputs::new(1, 0, failures.subscribe());
        assert!(inputs.lost_all());
        tokio::time::timeout(std::time::Duration::from_secs(1), inputs.wait_for_loss())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn coalesced_failures_keep_a_live_socket_or_tun_running() {
        let (failures, rx) = tokio::sync::watch::channel(Vec::new());
        let mut two = TrafficInputs::new(2, 0, rx.clone());
        let mut other_socket = TrafficInputs::new(3, 0, rx.clone());
        let mut other_tun = TrafficInputs::new(2, 1, rx);
        assert!(!two.lost_all());
        for tag in ["first", "second"] {
            failures.send_modify(|f| f.push((tag.to_owned(), io::ErrorKind::BrokenPipe)));
        }
        let limit = std::time::Duration::from_millis(50);
        tokio::time::timeout(limit, two.wait_for_loss())
            .await
            .unwrap();
        for live in [&mut other_socket, &mut other_tun] {
            assert!(!live.lost_all());
            assert!(
                tokio::time::timeout(limit, live.wait_for_loss())
                    .await
                    .is_err()
            );
        }
        failures.send_modify(|f| f.push(("last".to_owned(), io::ErrorKind::BrokenPipe)));
        tokio::time::timeout(limit, other_socket.wait_for_loss())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failure_after_subscription_wakes_the_waiter() {
        let (tx, rx) = tokio::sync::watch::channel(Vec::new());
        let mut inputs = TrafficInputs::new(2, 0, rx);
        let notify = async {
            for tag in ["one", "two"] {
                tokio::task::yield_now().await;
                tx.send_modify(|v| v.push((tag.to_owned(), io::ErrorKind::Other)));
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(inputs.wait_for_loss(), notify);
        })
        .await
        .unwrap();
        assert!(inputs.lost_all());
    }

    #[test]
    fn plan_keeps_raw_single_file_digest_and_merges_directories_in_name_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.json");
        let raw = "  { \"inbounds\": [{\"type\":\"socks\", \"tag\":\"b\"}] }\n";
        std::fs::write(&path, raw).unwrap();
        let single = read_plan(std::slice::from_ref(&path), &[]).unwrap();
        assert_eq!(single.json["inbounds"][0]["tag"], "b");
        #[cfg(feature = "cli-api")]
        assert_eq!(single.digest[..], Sha256::digest(raw.as_bytes())[..]);
        let another = dir.path().join("a.json");
        std::fs::write(&another, r#"{"inbounds":[{"type":"http","tag":"a"}]}"#).unwrap();
        let directory = &[dir.path().to_owned()];
        let merged = read_plan(&[], directory).unwrap();
        assert_eq!(merged.json["inbounds"][0]["tag"], "a");
        assert_eq!(merged.json["inbounds"][1]["tag"], "b");
        #[cfg(feature = "cli-api")]
        assert_eq!(
            merged.digest[..],
            Sha256::digest(serde_json::to_vec(&merged.json).unwrap())[..]
        );
        std::fs::write(&path, r#"{"route":{"rules":[],"\u0072ules":[]}}"#).unwrap();
        assert!(read_plan(&[path], &[]).is_err());
        assert!(read_plan(&[], directory).is_err());
    }
}
