const UNIT: &str = include_str!("../../../deploy/camera-hub.service");

fn active_lines() -> impl Iterator<Item = &'static str> {
    UNIT.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

#[test]
fn unit_hides_other_users_proc_entries_and_keeps_device_access() {
    let lines: Vec<&str> = active_lines().collect();
    assert!(lines.contains(&"ProtectProc=invisible"));
    assert!(lines.contains(&"ProcSubset=pid"));
    assert!(lines.contains(&"PrivateTmp=true"));
    assert!(!lines.contains(&"PrivateDevices=true"));
    assert!(!lines.contains(&"PrivateDevices=yes"));
}

#[test]
fn unit_applies_owner_only_umask() {
    assert!(active_lines().any(|line| line == "UMask=0077"));
}

#[test]
fn unit_template_uses_only_placeholder_home_paths() {
    for line in active_lines() {
        assert!(
            !line.contains("/home/"),
            "hard-coded home path in unit: {line}"
        );
        if line.contains(".local/share/camera-hub")
            || line.contains(".config/camera-hub")
            || line.contains(".local/bin/")
        {
            assert!(
                line.contains("__HUB_HOME__"),
                "state path without placeholder: {line}"
            );
        }
    }
}
