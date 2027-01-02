//! Optional Linux placement of large Vision relays. Keep both runtimes
//! alive in the synchronous caller, including through reload and shutdown.
use hopium_core::Config;
use std::io;
use tokio::runtime::{Builder, Handle, Runtime};

pub(crate) fn attach(cfg: Config, runtime: Option<&Handle>) -> Config {
    #[cfg(target_os = "linux")]
    return cfg.with_vision_relay_runtime(runtime.cloned());
    #[cfg(not(target_os = "linux"))]
    {
        debug_assert!(runtime.is_none());
        cfg
    }
}

pub(crate) fn prepare(
    main: &mut Builder,
    count: Option<usize>,
    server: bool,
) -> io::Result<Option<Runtime>> {
    let Some(count) = count else {
        return Ok(None);
    };
    if !cfg!(target_os = "linux") {
        return Err(io::Error::other("--vision-relay-workers requires Linux"));
    }
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let fallback = if server { available } else { available.min(2) };
    let total = match std::env::var_os("TOKIO_WORKER_THREADS") {
        None => fallback,
        Some(x) => x
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::other("invalid TOKIO_WORKER_THREADS"))?,
    };
    let primary = remaining(total, count)?;
    let bulk = Builder::new_multi_thread()
        .worker_threads(count)
        .thread_name("vision-relay")
        .enable_all()
        .build()?;
    main.worker_threads(primary);
    Ok(Some(bulk))
}

fn remaining(total: usize, count: usize) -> io::Result<usize> {
    if count == 0 || count >= total {
        return Err(io::Error::other(format!(
            "--vision-relay-workers must be positive and below the total worker count ({total})"
        )));
    }
    Ok(total - count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_preserves_budget_and_never_starves_setup() {
        assert_eq!(remaining(6, 3).unwrap(), 3);
        assert_eq!(remaining(6, 5).unwrap(), 1);
        for (total, count) in [(0, 0), (1, 1), (6, 0), (6, 6), (6, usize::MAX)] {
            assert!(remaining(total, count).is_err());
        }
    }

    #[test]
    fn no_selection_preserves_the_original_builder() {
        let mut main = Builder::new_multi_thread();
        main.worker_threads(2);
        assert!(prepare(&mut main, None, false).unwrap().is_none());
        let rt = main.build().unwrap();
        assert_eq!(rt.metrics().num_workers(), 2);
    }
}
