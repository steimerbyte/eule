//! V4L2 PTZ detection and control through `v4l2-ctl`.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use hub_core::CameraConfig;
use tokio::process::Command;

const V4L2_DETECT_TIMEOUT: Duration = Duration::from_millis(1500);
const V4L2_CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_V4L2_OUTPUT: usize = 64 * 1024;
const ERROR_TEXT_LIMIT: usize = 160;
const STEP_FRACTION: f64 = 0.08;
const PTZ_CONTROL_NAMES: [&str; 3] = ["pan_absolute", "tilt_absolute", "zoom_absolute"];

/// Resolved V4L2 PTZ controls and their current values for one camera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct V4l2Connection {
    device: String,
    controls: Vec<V4l2Control>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct V4l2Control {
    name: String,
    min: i64,
    max: i64,
    value: i64,
}

/// Detects supported PTZ controls on a local V4L2 device.
pub(crate) async fn detect(bin: &Path, camera: &CameraConfig) -> Result<V4l2Connection, String> {
    let args = ["-d", camera.device.as_str(), "--list-ctrls"];
    let output = run_v4l2(bin, &args, V4L2_DETECT_TIMEOUT).await?;
    if !output.status.success() {
        let message = failure_message("v4l2-ctl --list-ctrls", &output);
        return Err(message);
    }
    let stdout = bounded_text(&output.stdout);
    let controls = parse_controls(&stdout);
    if controls.is_empty() {
        return Err("no V4L2 PTZ controls available".to_owned());
    }
    Ok(V4l2Connection {
        device: camera.device.clone(),
        controls,
    })
}

/// Moves supported axes by 8% of their range per call and clamps to control bounds.
pub(crate) async fn apply_move(
    bin: &Path,
    connection: &mut V4l2Connection,
    pan: f64,
    tilt: f64,
    zoom: f64,
) -> Result<(), String> {
    let mut updates = Vec::new();
    for (index, control) in connection.controls.iter().enumerate() {
        let input = axis_input(control.name.as_str(), pan, tilt, zoom);
        if let Some(target) = axis_target(control, input)
            && target != control.value
        {
            updates.push((index, target));
        }
    }
    if updates.is_empty() {
        return Ok(());
    }
    let control_arg = build_set_ctrl_arg(connection, &updates);
    let args = [
        "-d",
        connection.device.as_str(),
        "--set-ctrl",
        control_arg.as_str(),
    ];
    let output = run_v4l2(bin, &args, V4L2_CONTROL_TIMEOUT).await?;
    if !output.status.success() {
        return Err(failure_message("v4l2-ctl --set-ctrl", &output));
    }
    for (index, target) in updates {
        if let Some(control) = connection.controls.get_mut(index) {
            control.value = target;
        }
    }
    Ok(())
}

fn axis_input(name: &str, pan: f64, tilt: f64, zoom: f64) -> f64 {
    match name {
        "pan_absolute" => pan,
        "tilt_absolute" => tilt,
        "zoom_absolute" => zoom,
        _ => 0.0,
    }
}

fn axis_target(control: &V4l2Control, input: f64) -> Option<i64> {
    if input == 0.0 || !input.is_finite() {
        return None;
    }
    let range = control.max as f64 - control.min as f64;
    if range <= 0.0 {
        return None;
    }
    let raw = control.value as f64 + range * STEP_FRACTION * input;
    if !raw.is_finite() {
        return None;
    }
    let clamped = (raw.round() as i64).clamp(control.min, control.max);
    (clamped != control.value).then_some(clamped)
}

fn build_set_ctrl_arg(connection: &V4l2Connection, updates: &[(usize, i64)]) -> String {
    let mut parts = Vec::with_capacity(updates.len());
    for (index, target) in updates {
        if let Some(control) = connection.controls.get(*index) {
            parts.push(format!("{}={target}", control.name));
        }
    }
    parts.join(",")
}

async fn run_v4l2(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => Err("v4l2-ctl timed out".to_owned()),
        Ok(Err(error)) => Err(format!("failed to spawn v4l2-ctl: {error}")),
        Ok(Ok(output)) => Ok(output),
    }
}

fn failure_message(command: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = stderr.trim();
    if text.is_empty() {
        format!("{command} failed with {}", output.status)
    } else {
        let bounded: String = text.chars().take(ERROR_TEXT_LIMIT).collect();
        format!("{command} failed: {bounded}")
    }
}

fn bounded_text(raw: &[u8]) -> String {
    let bounded = raw.get(..raw.len().min(MAX_V4L2_OUTPUT)).unwrap_or(raw);
    String::from_utf8_lossy(bounded).into_owned()
}

fn parse_controls(text: &str) -> Vec<V4l2Control> {
    text.lines().filter_map(parse_control_line).collect()
}

fn parse_control_line(line: &str) -> Option<V4l2Control> {
    let name = line.split_whitespace().next()?;
    if !PTZ_CONTROL_NAMES.contains(&name) {
        return None;
    }
    let min = extract_number(line, "min=")?;
    let max = extract_number(line, "max=")?;
    if min > max {
        return None;
    }
    let value = extract_number(line, "value=")
        .unwrap_or(min)
        .clamp(min, max);
    Some(V4l2Control {
        name: name.to_owned(),
        min,
        max,
        value,
    })
}

fn extract_number(line: &str, prefix: &str) -> Option<i64> {
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(prefix)?.parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v4l2_controls_with_bounds_and_values() {
        let text = "brightness 0x00980900 (int)    : min=0 max=255 step=1 default=128 value=64\n\
pan_absolute 0x009a0908 (int)    : min=-54000 max=54000 step=3600 default=0 value=1800\n\
tilt_absolute 0x009a0909 (int)    : min=-36000 max=36000 step=3600 default=0 value=-7200\n\
zoom_absolute 0x009a090a (int)    : min=100 max=500 step=1 default=100 value=300\n";
        let controls = parse_controls(text);
        assert_eq!(controls.len(), 3);
        assert_eq!(
            controls[0],
            V4l2Control {
                name: "pan_absolute".to_owned(),
                min: -54_000,
                max: 54_000,
                value: 1_800
            }
        );
        assert_eq!(controls[1].value, -7_200);
        assert_eq!(controls[2].max, 500);
    }

    #[test]
    fn computes_eight_percent_delta_and_clamps() {
        let control = V4l2Control {
            name: "pan_absolute".to_owned(),
            min: -10,
            max: 10,
            value: 9,
        };
        assert_eq!(axis_target(&control, 1.0), Some(10));
        assert_eq!(axis_target(&control, -1.0), Some(7));
        assert_eq!(axis_target(&control, 0.0), None);
        let edge = V4l2Control {
            value: 10,
            ..control
        };
        assert_eq!(axis_target(&edge, 1.0), None);
        assert_eq!(axis_target(&edge, 0.001), None);
    }
}
