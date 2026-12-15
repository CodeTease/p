mod support;

use support::{assert_failure, assert_success, p, stderr, stdout, TempDir};

#[test]
fn read_only_commands_do_not_execute_config_commands() {
    let dir = TempDir::new("cli-read-only");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"

[env]
DYN = "$(touch marker && echo resolved)"

[runner.default]
cmds = ["echo $DYN"]

[runner.other]
cmds = ["echo other"]
"#,
    );

    let list = p(dir.path(), &["--list"]);
    assert_success(&list);
    assert!(stdout(&list).contains("default"));
    assert!(stdout(&list).contains("other"));
    assert!(!dir.exists("marker"));

    for args in [&["--info"][..], &["--env"][..], &["default", "--dry-run"][..]] {
        let output = p(dir.path(), args);
        assert_success(&output);
        assert!(!dir.exists("marker"), "{:?} executed config commands", args);
    }

    let missing = p(dir.path(), &["no-such-task"]);
    assert_failure(&missing);
    assert!(!dir.exists("marker"));
}

#[test]
fn help_and_version_work_without_a_config() {
    let dir = TempDir::new("cli-help");

    let help = p(dir.path(), &["--help"]);
    assert_success(&help);
    assert!(stdout(&help).contains("Usage"));

    let version = p(dir.path(), &["--version"]);
    assert_success(&version);
    assert!(stdout(&version).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn jobs_must_be_positive() {
    let dir = TempDir::new("cli-jobs-zero");
    let output = p(dir.path(), &["--jobs", "0", "default"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("invalid value"), "{error}");
    assert!(error.contains("0"), "{error}");
}

#[test]
fn missing_config_is_a_clear_error_for_every_entry_point() {
    let dir = TempDir::new("cli-missing-config");

    for args in [
        &["--list"][..],
        &["--info"][..],
        &["--env"][..],
        &["default"][..],
    ] {
        let output = p(dir.path(), args);
        assert_failure(&output);
        let error = stderr(&output);
        assert!(
            error.contains("p.toml") && error.contains("not found"),
            "{:?} produced: {error}",
            args
        );
        assert!(!error.contains("panicked"));
    }
}

#[test]
fn env_trace_shows_sources_and_redacts_sensitive_values() {
    let dir = TempDir::new("cli-provenance");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"

[env]
TOKEN_SECRET = "base-secret"
PLAIN = "base"

[runner.default]
cmds = ["echo hi"]
"#,
    );
    dir.write(
        "p.local.toml",
        r#"
[env]
PLAIN = "extension"
"#,
    );
    dir.write(".env", "PLAIN=dotenv\nTOKEN_SECRET=dotenv-secret\n");

    let output = p(dir.path(), &["--env", "--trace"]);
    assert_success(&output);
    let text = stdout(&output);

    assert!(text.contains("p.toml"));
    assert!(text.contains("p.local.toml"));
    assert!(text.contains(".env"));
    assert!(text.contains("[REDACTED]"));
    assert!(!text.contains("base-secret"));
    assert!(!text.contains("dotenv-secret"));
}
