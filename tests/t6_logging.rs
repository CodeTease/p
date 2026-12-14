mod support;

use std::path::Path;
use support::{
    assert_failure, assert_success, files_under, p, stdout, TempDir,
};

fn log_files(dir: &TempDir) -> Vec<std::path::PathBuf> {
    files_under(&dir.join(".p/logs"))
}

#[test]
fn always_strategy_writes_one_log_per_command() {
    let dir = TempDir::new("log-always");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
log_strategy = "always"

[runner.two]
cmds = ["echo first", "echo second", "echo third"]
"#,
    );

    assert_success(&p(dir.path(), &["two"]));
    let logs = log_files(&dir);
    assert_eq!(logs.len(), 3, "expected three log files, got {logs:?}");

    let mut commands = Vec::new();
    for log in logs {
        let content = std::fs::read_to_string(&log).unwrap();
        commands.push(
            content
                .lines()
                .find(|line| line.starts_with("Command: "))
                .unwrap_or_default()
                .to_string(),
        );
    }
    commands.sort();
    assert_eq!(
        commands,
        vec![
            "Command: echo first".to_string(),
            "Command: echo second".to_string(),
            "Command: echo third".to_string(),
        ]
    );
}

#[test]
fn error_only_logs_failures_but_not_successes() {
    let dir = TempDir::new("log-error-only");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
log_strategy = "error-only"

[runner.good]
cmds = ["echo fine"]

[runner.bad]
cmds = ["exit 1"]
"#,
    );

    assert_success(&p(dir.path(), &["good"]));
    assert!(log_files(&dir).is_empty());

    let bad = p(dir.path(), &["bad"]);
    assert_failure(&bad);
    let logs = log_files(&dir);
    assert_eq!(logs.len(), 1);
    let content = std::fs::read_to_string(&logs[0]).unwrap();
    assert!(content.contains("Command: exit 1"));
}

#[test]
fn none_strategy_writes_no_logs() {
    let dir = TempDir::new("log-none");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
log_strategy = "none"

[runner.noop]
cmds = ["echo fine"]
"#,
    );

    assert_success(&p(dir.path(), &["noop"]));
    assert!(!dir.exists(".p"));
}

#[test]
fn env_snapshot_and_custom_patterns_are_redacted_in_the_log() {
    let dir = TempDir::new("log-redaction");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
log_strategy = "always"
secret_patterns = ["TOPSECRET[^ ]*"]

[env]
API_KEY = "abc123"

[runner.leak]
cmds = ["echo TOPSECRET=abc123"]
"#,
    );

    assert_success(&p(dir.path(), &["leak"]));
    let logs = log_files(&dir);
    assert_eq!(logs.len(), 1);
    let content = std::fs::read_to_string(&logs[0]).unwrap();

    assert!(content.contains("API_KEY = [REDACTED]"));
    assert!(content.contains("[REDACTED]"));
    assert!(!content.contains("TOPSECRET"));
    assert!(!content.contains("abc123"));
}

#[test]
fn console_output_is_redacted_too() {
    let dir = TempDir::new("log-console-redaction");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
secret_patterns = ["TOPSECRET[^ ]*"]

[env]
API_KEY = "abc123"

[runner.leak]
cmds = ["echo TOPSECRET=abc123", "echo API_KEY=abc123 hidden", "echo $API_KEY"]
"#,
    );

    let output = p(dir.path(), &["leak"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(!text.contains("TOPSECRET"));
    assert!(!text.contains("abc123"));
    assert!(!text.contains("hidden"));
    assert!(text.contains("API_KEY=[REDACTED]"));
    assert_eq!(text.lines().last(), Some("[REDACTED]"));
}

#[test]
fn task_names_cannot_escape_the_log_directory() {
    let dir = TempDir::new("log-task-name");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"
log_strategy = "always"

[runner."../evil name"]
cmds = ["echo hi"]
"#,
    );

    assert_success(&p(dir.path(), &["../evil name"]));
    let logs = log_files(&dir);
    assert_eq!(logs.len(), 1);

    let log = &logs[0];
    assert!(log.starts_with(dir.join(".p/logs")));
    let name = log.file_name().unwrap().to_string_lossy().to_string();
    assert!(!name.contains(".."));
    assert!(!name.contains('/'));
    assert!(!Path::new(&name).is_absolute());
}
