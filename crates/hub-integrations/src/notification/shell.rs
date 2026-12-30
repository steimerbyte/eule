//! Bounded, shell-free execution of MotionEye-style command hooks.
//!
//! Each setting may contain multiple commands separated by top-level `;`
//! (quotes respected). Every command is tokenised with `shlex`, placeholders
//! are substituted into argv tokens only, and the process is spawned directly
//! via `tokio::process::Command` with a cleared environment (only `PATH` is
//! preserved) and a kill-on-timeout guard.

use std::time::Duration;

use thiserror::Error;

use crate::process::{CommandOutput, ProcessError, run_argv};
use crate::template::{TemplateValues, expand_shell_template};

/// Maximum number of `;`-separated commands per hook string.
pub(crate) const MAX_COMMANDS: usize = 8;
/// Maximum argv length per command.
pub(crate) const MAX_ARGS: usize = 64;
/// Maximum bytes per argv token (after placeholder expansion as well).
pub(crate) const MAX_ARG_BYTES: usize = 2048;
/// Maximum captured bytes per stream.
pub(crate) const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Shell hook execution error.
#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum ShellError {
    /// Command string could not be parsed or exceeded limits.
    #[error("invalid shell command: {0}")]
    Parse(String),
    /// Program could not be spawned.
    #[error("failed to start shell command: {0}")]
    Spawn(String),
    /// Command exceeded its timeout and was killed.
    #[error("shell command timed out")]
    Timeout,
    /// Waiting for the command failed.
    #[error("shell command failed: {0}")]
    Io(String),
}

/// Result of one executed command.
pub(crate) type ShellOutcome = CommandOutput;

fn split_command_string(input: &str) -> Result<Vec<String>, ShellError> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quote != Some('\'') => {
                current.push(ch);
                escaped = true;
            }
            '\'' | '"' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                }
                current.push(ch);
            }
            ';' if quote.is_none() => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    segments.push(trimmed.to_owned());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() || escaped {
        return Err(ShellError::Parse("unbalanced quote or escape".to_owned()));
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_owned());
    }
    if segments.len() > MAX_COMMANDS {
        return Err(ShellError::Parse(format!(
            "too many commands (max {MAX_COMMANDS})"
        )));
    }
    Ok(segments)
}

/// Splits a hook string into commands and argv tokens without executing it.
pub(crate) fn parse_shell_commands(input: &str) -> Result<Vec<Vec<String>>, ShellError> {
    if input.trim().is_empty() {
        return Ok(Vec::new());
    }
    let segments = split_command_string(input)?;
    let mut commands = Vec::with_capacity(segments.len());
    for segment in segments {
        let Some(argv) = shlex::split(&segment) else {
            return Err(ShellError::Parse("unbalanced quotes".to_owned()));
        };
        if argv.is_empty() {
            continue;
        }
        if argv.len() > MAX_ARGS {
            return Err(ShellError::Parse(format!(
                "too many arguments (max {MAX_ARGS})"
            )));
        }
        if argv.iter().any(|arg| arg.len() > MAX_ARG_BYTES) {
            return Err(ShellError::Parse(format!(
                "argument too long (max {MAX_ARG_BYTES} bytes)"
            )));
        }
        commands.push(argv);
    }
    Ok(commands)
}

fn expand_argv(argv: &[String], values: &TemplateValues) -> Result<Vec<String>, ShellError> {
    let expanded: Vec<String> = argv
        .iter()
        .map(|arg| expand_shell_template(arg, values))
        .collect();
    if expanded.first().is_none_or(|program| program.is_empty()) {
        return Err(ShellError::Parse("empty command name".to_owned()));
    }
    if expanded.iter().any(|arg| arg.len() > MAX_ARG_BYTES) {
        return Err(ShellError::Parse(format!(
            "expanded argument too long (max {MAX_ARG_BYTES} bytes)"
        )));
    }
    Ok(expanded)
}

/// Runs one argv command without a shell, enforcing timeout and output caps.
pub(crate) async fn run_command(
    argv: &[String],
    timeout: Duration,
) -> Result<ShellOutcome, ShellError> {
    let Some(program) = argv.first() else {
        return Err(ShellError::Parse("empty command".to_owned()));
    };
    run_argv(program, &argv[1..], timeout, MAX_OUTPUT_BYTES)
        .await
        .map_err(|error| match error {
            ProcessError::Spawn(message) => ShellError::Spawn(message),
            ProcessError::Timeout => ShellError::Timeout,
            ProcessError::Io(message) => ShellError::Io(message),
        })
}

/// Parses, expands and runs all commands in a hook string sequentially.
pub(crate) async fn run_shell_hooks(
    command_string: &str,
    values: &TemplateValues,
    timeout: Duration,
) -> Result<Vec<ShellOutcome>, ShellError> {
    let commands = parse_shell_commands(command_string)?;
    let mut outcomes = Vec::with_capacity(commands.len());
    for argv in commands {
        let expanded = expand_argv(&argv, values)?;
        outcomes.push(run_command(&expanded, timeout).await?);
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::TemplateEvent;
    use chrono::{DateTime, Utc};

    fn values() -> TemplateValues {
        TemplateValues::from_event(&TemplateEvent {
            camera: "Cam",
            timestamp: DateTime::parse_from_rfc3339("2026-01-15T12:34:56Z")
                .expect("timestamp")
                .with_timezone(&Utc),
            timezone: "UTC",
            event_id: 7,
            event_type: "motion",
            event_phase: "event_start",
            picture: "/p.jpg",
            movie: "/m.mp4",
        })
    }

    #[test]
    fn parses_semicolon_commands_and_quotes() {
        let parsed = parse_shell_commands("/bin/echo 'a; b' --flag; /bin/true").expect("parse");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], vec!["/bin/echo", "a; b", "--flag"]);
        assert_eq!(parsed[1], vec!["/bin/true"]);
        assert!(parse_shell_commands("  ").expect("empty").is_empty());
    }

    #[test]
    fn rejects_unbalanced_and_oversized_inputs() {
        assert!(matches!(
            parse_shell_commands("/bin/echo 'unterminated"),
            Err(ShellError::Parse(_))
        ));
        let too_many_commands = (0..=MAX_COMMANDS)
            .map(|_| "/bin/true")
            .collect::<Vec<_>>()
            .join("; ");
        assert!(matches!(
            parse_shell_commands(&too_many_commands),
            Err(ShellError::Parse(_))
        ));
        let too_many_args = format!("/bin/echo {}", "a ".repeat(MAX_ARGS + 1));
        assert!(matches!(
            parse_shell_commands(&too_many_args),
            Err(ShellError::Parse(_))
        ));
        let long_arg = format!("/bin/echo {}", "x".repeat(MAX_ARG_BYTES + 1));
        assert!(matches!(
            parse_shell_commands(&long_arg),
            Err(ShellError::Parse(_))
        ));
    }

    #[test]
    fn placeholder_values_stay_inside_one_argv_token() {
        let mut template_values = values();
        template_values.camera = "evil; touch /tmp/x $(id)".to_owned();
        let commands = parse_shell_commands("/bin/echo %c").expect("parse");
        let expanded = expand_argv(&commands[0], &template_values).expect("expand");
        assert_eq!(
            expanded,
            vec![
                "/bin/echo".to_owned(),
                "evil; touch /tmp/x $(id)".to_owned()
            ]
        );
        let empty_program = expand_argv(&["".to_owned()], &template_values);
        assert!(matches!(empty_program, Err(ShellError::Parse(_))));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runs_echo_and_clears_environment() {
        let outcomes = run_shell_hooks("/bin/echo %c %q", &values(), Duration::from_secs(2))
            .await
            .expect("run hooks");
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].exit_code, Some(0));
        assert_eq!(outcomes[0].stdout, "Cam 7\n");
        assert!(!outcomes[0].timed_out);

        let env_outcome = run_command(&["env".to_owned()], Duration::from_secs(2))
            .await
            .expect("run env");
        assert_eq!(env_outcome.exit_code, Some(0));
        let lines: Vec<&str> = env_outcome.stdout.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("PATH="));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kills_on_timeout_and_caps_output() {
        let started = std::time::Instant::now();
        let timed_out = run_command(
            &["sleep".to_owned(), "5".to_owned()],
            Duration::from_millis(100),
        )
        .await;
        assert_eq!(timed_out, Err(ShellError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(3));

        let capped = run_command(&["yes".to_owned()], Duration::from_secs(2))
            .await
            .expect("yes exits when the pipe closes at the cap");
        assert_eq!(capped.stdout.len(), MAX_OUTPUT_BYTES);
        assert!(!capped.timed_out);
    }
}
