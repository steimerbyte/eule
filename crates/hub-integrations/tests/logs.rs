#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use expect/unwrap for fixtures and assertions"
)]
use std::fs;
use std::os::unix::fs::symlink;

use chrono::DateTime;
use hub_integrations::system::{LogError, LogService, validate_log_name};

fn write(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create dirs");
    }
    fs::write(path, content).expect("write fixture");
}

#[test]
fn log_name_allowlist_rejects_traversal_and_non_logs() {
    assert!(validate_log_name("hub.log"));
    assert!(validate_log_name("ustreamer-1.log"));
    assert!(validate_log_name("ffmpeg_2.log"));
    assert!(!validate_log_name(""));
    assert!(!validate_log_name("hub.txt"));
    assert!(!validate_log_name(".log"));
    assert!(!validate_log_name("../hub.log"));
    assert!(!validate_log_name("sub/hub.log"));
    assert!(!validate_log_name("sub\\hub.log"));
    assert!(!validate_log_name("hub log.log"));
    assert!(!validate_log_name("hub.log/"));
    assert!(!validate_log_name(&format!("{}.log", "a".repeat(200))));
}

#[test]
fn list_logs_returns_sorted_regular_log_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let logs_dir = data_dir.join("logs");
    write(&logs_dir.join("hub.log"), "line 1\nline 2\n");
    write(&logs_dir.join("ustreamer-1.log"), "streamer\n");
    write(&logs_dir.join("notes.txt"), "ignored");
    write(&logs_dir.join("hub.log.bak"), "ignored");
    fs::create_dir_all(logs_dir.join("nested.log")).expect("nested dir");
    write(&temp.path().join("secret.txt"), "secret");
    symlink(temp.path().join("secret.txt"), logs_dir.join("evil.log")).expect("symlink");

    let service = LogService::from_data_dir(&data_dir);
    let logs = service.list_logs().expect("list logs");
    let names: Vec<&str> = logs.iter().map(|info| info.name.as_str()).collect();
    assert_eq!(names, vec!["hub.log", "ustreamer-1.log"]);
    assert_eq!(logs[0].size_bytes, 14);
    DateTime::parse_from_rfc3339(&logs[0].modified_at).expect("rfc3339 mtime");
    assert!(logs.iter().all(|info| info.name != "evil.log"));
}

#[test]
fn read_log_tails_clamps_and_bounds_lines() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = LogService::from_data_dir(temp.path());
    let logs_dir = temp.path().join("logs");
    let mut content = String::new();
    for index in 1..=10 {
        content.push_str(&format!("line {index}\n"));
    }
    write(&logs_dir.join("hub.log"), &content);

    let tail = service.read_log("hub.log", 3).expect("read tail");
    assert_eq!(tail, "line 8\nline 9\nline 10\n");
    assert_eq!(
        service.read_log("hub.log", 0).expect("clamped"),
        "line 10\n"
    );

    let mut many = String::new();
    for index in 1..=2100 {
        many.push_str(&format!("l{index}\n"));
    }
    write(&logs_dir.join("many.log"), &many);
    let clamped = service.read_log("many.log", 5000).expect("clamped to max");
    assert_eq!(clamped.lines().count(), 2000);
    assert_eq!(clamped.lines().next(), Some("l101"));
    assert_eq!(clamped.lines().last(), Some("l2100"));

    let long_line = format!("{}\n", "x".repeat(5000));
    write(&logs_dir.join("long.log"), &long_line);
    let truncated = service.read_log("long.log", 10).expect("truncated line");
    assert_eq!(truncated.trim_end().len(), 4096);

    assert!(matches!(
        service.read_log("missing.log", 10),
        Err(LogError::NotFound(_))
    ));
    for bad in ["../hub.log", "hub.txt", "a/b.log", "", "sub\\hub.log"] {
        assert!(
            matches!(service.read_log(bad, 10), Err(LogError::InvalidName(_))),
            "expected invalid name for {bad:?}"
        );
    }
    assert!(matches!(
        service.read_log("evil.log", 10),
        Err(LogError::NotFound(_))
    ));
}

#[test]
fn read_log_respects_tail_window_and_handles_invalid_utf8() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = LogService::from_data_dir(temp.path());
    let logs_dir = temp.path().join("logs");
    fs::create_dir_all(&logs_dir).expect("logs dir");
    let mut big = vec![b'a'; 4 * 1024 * 1024 + 100];
    big.extend_from_slice(b"\ntail-one\n\xff\xfe binary\ntail-two\n");
    fs::write(logs_dir.join("big.log"), &big).expect("write big log");
    let tail = service.read_log("big.log", 10).expect("read big log");
    let lines: Vec<&str> = tail.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], "tail-one");
    assert!(lines[1].contains("binary"));
    assert_eq!(lines[2], "tail-two");
}

#[test]
fn missing_log_dir_lists_empty() {
    let temp = tempfile::tempdir().expect("tempdir");
    let service = LogService::new(temp.path().join("no-logs"));
    assert!(service.list_logs().expect("list missing dir").is_empty());
    assert!(matches!(
        service.read_log("hub.log", 10),
        Err(LogError::NotFound(_))
    ));
}
