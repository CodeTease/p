mod support;

use support::{
    assert_failure, assert_success, last_stdout_line, p, p_with_env, stderr, stdout, TempDir,
};

#[cfg(unix)]
use std::time::{Duration, Instant};

#[test]
fn extensions_load_alphabetically_and_override_env_and_tasks() {
    let dir = TempDir::new("config-extensions");
    dir.write(
        "p.toml",
        r#"
[env]
LAYER = "base"

[runner.show]
cmds = ["echo base-task"]
"#,
    );
    dir.write(
        "p.local.toml",
        r#"
[env]
LAYER = "local"

[runner.show]
cmds = ["echo local-task"]
"#,
    );
    dir.write(
        "p.ci.toml",
        r#"
[env]
LAYER = "ci"

[runner.show]
cmds = ["echo ci-task"]
"#,
    );

    let run = p(dir.path(), &["show"]);
    assert_success(&run);
    assert!(stdout(&run).contains("local-task"));

    let env = p(dir.path(), &["--env"]);
    assert_success(&env);
    assert!(stdout(&env).contains("LAYER = local"));
}

#[test]
fn dotenv_overrides_toml_and_penv_selects_the_file() {
    let dir = TempDir::new("config-dotenv");
    dir.write(
        "p.toml",
        r#"
[env]
FOO = "toml"

[runner.echo]
cmds = ["echo $FOO"]
"#,
    );
    dir.write(".env", "FOO=dotenv\n");
    dir.write(".env.prod", "FOO=prod\n");

    let normal = p(dir.path(), &["echo"]);
    assert_success(&normal);
    assert_eq!(last_stdout_line(&normal), "dotenv");

    let prod = p_with_env(dir.path(), &["echo"], &[("P_ENV", "prod")]);
    assert_success(&prod);
    assert_eq!(last_stdout_line(&prod), "prod");

    // With P_ENV set, .env is not consulted; a missing override file is ignored.
    let missing = p_with_env(dir.path(), &["echo"], &[("P_ENV", "does-not-exist")]);
    assert_success(&missing);
    assert_eq!(last_stdout_line(&missing), "toml");
}

#[test]
fn project_and_module_together_are_rejected_cleanly() {
    let dir = TempDir::new("config-exclusive");
    dir.write(
        "p.toml",
        r#"
[project]
name = "one"

[module]
name = "two"

[runner.default]
cmds = ["echo nope"]
"#,
    );

    let output = p(dir.path(), &["--list"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("cannot contain both"));
    assert!(!error.contains("panicked"));
}

#[test]
fn extension_may_introduce_a_project_section() {
    let dir = TempDir::new("config-extension-project");
    dir.write(
        "p.toml",
        r#"
[runner.default]
cmds = ["echo hi"]
"#,
    );
    dir.write(
        "p.local.toml",
        r#"
[project]
name = "extension-project"
version = "1.2.3"
description = "introduced by an extension"
"#,
    );

    let output = p(dir.path(), &["--info"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("extension-project"));
    assert!(text.contains("1.2.3"));
}

#[test]
fn dynamic_variables_resolve_for_real_task_runs() {
    let dir = TempDir::new("config-dynamic");
    dir.write(
        "p.toml",
        r#"
[env]
DYN = "$(echo ok)"

[runner.run]
cmds = ["echo $DYN"]
"#,
    );

    let output = p(dir.path(), &["run"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "ok");
}

#[test]
fn dynamic_env_resolution_keeps_output_off_the_console() {
    let dir = TempDir::new("config-dynamic-quiet");
    dir.write(
        "p.toml",
        r#"
[env]
DYN = "$(echo SHOULD-NOT-PRINT)"

[runner.run]
cmds = ["echo ran"]
"#,
    );

    let output = p(dir.path(), &["run"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(!text.contains("SHOULD-NOT-PRINT"), "{text}");
    assert!(!text.contains("[env:DYN]"), "{text}");
    assert!(text.contains("ran"), "{text}");
}

#[cfg(unix)]
#[test]
fn dynamic_env_value_comes_from_stdout_only() {
    let dir = TempDir::new("config-dynamic-stdout");
    dir.write(
        "p.toml",
        r#"
[env]
MIXED = "$(sh -c 'echo out; echo err >&2')"

[runner.run]
cmds = ['echo "[$MIXED]"']
"#,
    );

    let output = p(dir.path(), &["run"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "[out]");
}

#[cfg(unix)]
#[test]
fn dynamic_env_resolution_honours_the_task_timeout() {
    let dir = TempDir::new("config-dynamic-timeout");
    dir.write(
        "p.toml",
        r#"
[env]
SLOW = "$(sleep 5)"

[runner.run]
cmds = ["echo ran"]
timeout = 1
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["run"]);
    let elapsed = started.elapsed();

    assert_failure(&output);
    assert!(
        elapsed < Duration::from_secs(4),
        "env timeout took too long: {:?}",
        elapsed
    );
    assert!(stderr(&output).contains("timed out"));
}

#[test]
fn inspection_commands_never_execute_dynamic_values() {
    let dir = TempDir::new("config-inspection");
    dir.write(
        "p.toml",
        r#"
[project]
name = "audit"

[env]
DYN = "$(touch marker && echo resolved)"

[runner.default]
cmds = ["echo $DYN"]
"#,
    );

    let commands: &[&[&str]] = &[
        &["--list"],
        &["--info"],
        &["--env"],
        &["default", "--dry-run"],
        &["no-such-task"],
    ];

    for args in commands {
        let _ = p(dir.path(), args);
        assert!(
            !dir.exists("marker"),
            "inspection command {:?} executed the dynamic value",
            args
        );
    }
}

#[test]
fn env_trace_keeps_base_extension_and_dotenv_order() {
    let dir = TempDir::new("config-provenance");
    dir.write(
        "p.toml",
        r#"
[env]
LAYER = "base"

[runner.default]
cmds = ["echo hi"]
"#,
    );
    dir.write(
        "p.local.toml",
        r#"
[env]
LAYER = "$(echo extension)"
"#,
    );
    dir.write(".env", "LAYER='$(echo dotenv)'\n");

    let output = p(dir.path(), &["--env", "--trace"]);
    assert_success(&output);
    let text = stdout(&output);

    let base = text.find("base").expect("base value missing");
    let extension = text.find("$(echo extension)").expect("extension value missing");
    let dotenv = text.find("$(echo dotenv)").expect("dotenv value missing");
    assert!(base < extension, "base should come before extension: {text}");
    assert!(
        extension < dotenv,
        "extension should come before dotenv: {text}"
    );
}
