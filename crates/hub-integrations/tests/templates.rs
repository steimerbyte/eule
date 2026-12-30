#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use expect/unwrap for fixtures and assertions"
)]
use chrono::{DateTime, Utc};
use hub_integrations::template::{
    TemplateEscape, TemplateEvent, TemplateValues, expand_braced_template, expand_percent_template,
    expand_shell_template,
};
use serde_json::Value;

fn fixed_utc() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-01-15T12:34:56Z")
        .expect("fixed timestamp")
        .with_timezone(&Utc)
}

fn fixed_values(timezone: &str) -> TemplateValues {
    TemplateValues::from_event(&TemplateEvent {
        camera: "Front Door",
        timestamp: fixed_utc(),
        timezone,
        event_id: 42,
        event_type: "motion",
        event_phase: "event_start",
        picture: "/data/1/pictures/a.jpg",
        movie: "/data/1/movies/a.mp4",
    })
}

#[test]
fn timestamps_use_configured_timezone_and_dst() {
    let winter = fixed_values("Europe/Berlin");
    assert_eq!(winter.time, "2026-01-15 13:34:56");
    assert_eq!(winter.timestamp, "2026-01-15T12:34:56Z");
    let summer_values = TemplateValues::from_event(&TemplateEvent {
        camera: "Cam",
        timestamp: DateTime::parse_from_rfc3339("2026-07-01T12:00:00Z")
            .expect("summer timestamp")
            .with_timezone(&Utc),
        timezone: "Europe/Berlin",
        event_id: 1,
        event_type: "motion",
        event_phase: "event_start",
        picture: "",
        movie: "",
    });
    assert_eq!(summer_values.time, "2026-07-01 14:00:00");
    let fallback = fixed_values("Not/AZone");
    assert_eq!(fallback.time, "2026-01-15 12:34:56");
}

#[test]
fn percent_placeholders_expand_and_keep_unknown() {
    let values = fixed_values("Europe/Berlin");
    let expanded =
        expand_percent_template("%Y-%m-%d %H:%M:%S q=%q f=%f v=%v c=%c 100%% %x", &values);
    assert_eq!(
        expanded,
        "2026-01-15 13:34:56 q=42 f=/data/1/pictures/a.jpg v=/data/1/movies/a.mp4 c=Front Door 100% %x"
    );
}

#[test]
fn braced_placeholders_are_escaped_per_context() {
    let mut values = fixed_values("Europe/Berlin");
    values.camera = "Cam \"One\"\nLine".to_owned();
    let raw = expand_braced_template(
        "{camera}|{event}|{event_type}|{event_phase}|{time}|{unknown}",
        &values,
        TemplateEscape::Raw,
    );
    assert_eq!(
        raw,
        "Cam \"One\"\nLine|42|motion|event_start|2026-01-15 13:34:56|{unknown}"
    );

    let json_template = r#"{"camera":"{camera}","event":"{event}","phase":"{event_phase}"}"#;
    let json_body = expand_braced_template(json_template, &values, TemplateEscape::JsonString);
    let parsed: Value = serde_json::from_str(&json_body).expect("valid JSON after escaping");
    assert_eq!(parsed["camera"], "Cam \"One\"\nLine");
    assert_eq!(parsed["event"], "42");
    assert_eq!(parsed["phase"], "event_start");

    values.camera = "a b&c=d".to_owned();
    let form = expand_braced_template(
        "camera={camera}&event={event}",
        &values,
        TemplateEscape::FormValue,
    );
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(form.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(pairs[0], ("camera".to_owned(), "a b&c=d".to_owned()));
    assert_eq!(pairs[1], ("event".to_owned(), "42".to_owned()));

    let query = expand_braced_template("{camera}", &values, TemplateEscape::UrlQuery);
    assert_eq!(query, "a%20b%26c%3Dd");
}

#[test]
fn shell_expansion_is_single_pass_and_token_safe() {
    let mut values = fixed_values("Europe/Berlin");
    values.camera = "{movie} %q".to_owned();
    let expanded = expand_shell_template("{camera} %c %q {camera}", &values);
    assert_eq!(expanded, "{movie} %q {movie} %q 42 {movie} %q");
}

#[test]
fn expansion_output_is_bounded() {
    let mut values = fixed_values("Europe/Berlin");
    values.camera = "x".repeat(100);
    let huge_template = "{camera}".repeat(10_000);
    let expanded = expand_braced_template(&huge_template, &values, TemplateEscape::Raw);
    assert!(expanded.len() <= 256 * 1024);
    assert!(expanded.len() > 200 * 1024);
    let percent = expand_percent_template(&"%c".repeat(10_000), &values);
    assert!(percent.len() <= 256 * 1024);
}

#[test]
fn literal_json_braces_do_not_swallow_placeholders() {
    let values = fixed_values("UTC");
    let template = r#"{"camera":"{camera}","nested":{"event":"{event}"}}"#;
    let expanded = expand_braced_template(template, &values, TemplateEscape::JsonString);
    let parsed: serde_json::Value = serde_json::from_str(&expanded).expect("valid json");
    assert_eq!(parsed["camera"], "Front Door");
    assert_eq!(parsed["nested"]["event"], "42");
    assert_eq!(
        expand_braced_template("{unknown} {}", &values, TemplateEscape::Raw),
        "{unknown} {}"
    );
    assert_eq!(
        expand_shell_template(r#"{"k":"%c {camera}"}"#, &values),
        r#"{"k":"Front Door Front Door"}"#
    );
}
