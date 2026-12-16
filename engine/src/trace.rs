use std::sync::LazyLock;
use std::time::Instant;

pub(crate) static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("CACHETERIA_TRACE").is_some());

pub(crate) fn start() -> Option<Instant> {
    ENABLED.then(Instant::now)
}

pub(crate) fn finish(start: Option<Instant>, phase: &str) {
    if let Some(start) = start {
        eprintln!(
            "[cacheteria-trace] phase {phase} {} us",
            start.elapsed().as_micros()
        );
    }
}
