#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test code asserts with expect/unwrap"
)]

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use hub_integrations::system::RustcVersionCache;

#[test]
fn rustc_version_probe_runs_once_and_caches_none() {
    let cache = RustcVersionCache::new();
    let calls = AtomicUsize::new(0);
    let first = cache.cached(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        Some("rustc 1.100.0 (dummy)".to_owned())
    });
    let second = cache.cached(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        Some("rustc 9.9.9 (changed)".to_owned())
    });
    assert_eq!(first.as_deref(), Some("rustc 1.100.0 (dummy)"));
    assert_eq!(second, first);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let missing = RustcVersionCache::new();
    let missing_calls = AtomicUsize::new(0);
    let none = missing.cached(|| {
        missing_calls.fetch_add(1, Ordering::SeqCst);
        None
    });
    let still_none = missing.cached(|| {
        missing_calls.fetch_add(1, Ordering::SeqCst);
        Some("late".to_owned())
    });
    assert_eq!(none, None);
    assert_eq!(still_none, None);
    assert_eq!(missing_calls.load(Ordering::SeqCst), 1);
}

fn run_dummy_probe(counter_path: &Path) -> Option<String> {
    let output = Command::new("sh")
        .args(["-c", "echo rustc 1.100.0; echo run >> \"$1\"", "sh"])
        .arg(counter_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[test]
fn cached_probe_spawns_dummy_command_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let counter_path = dir.path().join("probe-runs");
    let cache = RustcVersionCache::new();
    let first = cache.cached(|| run_dummy_probe(&counter_path));
    let second = cache.cached(|| run_dummy_probe(&counter_path));
    assert_eq!(first.as_deref(), Some("rustc 1.100.0"));
    assert_eq!(second, first);
    let runs = std::fs::read_to_string(&counter_path)
        .expect("read counter")
        .lines()
        .count();
    assert_eq!(runs, 1);
}
