mod support;

use support::{assert_success, last_stdout_line, p, stdout, TempDir};

#[test]
fn single_quoted_awk_program_is_not_rewritten() {
    let dir = TempDir::new("expand-awk");
    dir.write(
        "p.toml",
        r#"
[runner.awk]
cmds = ["awk '{print $1}'"]
"#,
    );
    dir.write("f.txt", "one two\n");

    let output = p(dir.path(), &["awk", "--", "f.txt"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "one");
}

#[test]
fn multi_digit_positions_match_greedily() {
    let dir = TempDir::new("expand-ten");
    dir.write(
        "p.toml",
        r#"
[runner.ten]
cmds = ["echo $10"]
"#,
    );

    let output = p(
        dir.path(),
        &["ten", "--", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j"],
    );
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "j");
}

#[test]
fn splat_inside_single_quotes_is_left_alone() {
    let dir = TempDir::new("expand-splat");
    dir.write(
        "p.toml",
        r#"
[runner.splat]
cmds = ["echo '$@'"]
"#,
    );

    let output = p(dir.path(), &["splat", "--", "argument"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("$@"), "splat was expanded: {text}");
    assert!(text.contains("argument"), "argument was not appended: {text}");
}

#[test]
fn double_quoted_position_keeps_spaces_in_one_word() {
    let dir = TempDir::new("expand-double");
    dir.write(
        "p.toml",
        r#"
[runner.double]
cmds = ["printf '[%s]\\n' \"$1\""]
"#,
    );

    let output = p(dir.path(), &["double", "--", "a b"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "[a b]");
}

#[test]
fn shell_does_not_expand_environment_values_inside_single_quotes() {
    let dir = TempDir::new("expand-quotes");
    dir.write(
        "p.toml",
        r#"
[env]
FOO = "bar"

[runner.quote]
cmds = ["echo '$FOO'"]
"#,
    );

    let output = p(dir.path(), &["quote"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "$FOO");
}

#[test]
fn environment_value_metacharacters_stay_data() {
    let dir = TempDir::new("expand-injection");
    dir.write(
        "p.toml",
        r#"
[env]
EVIL = "safe; echo INJECTED"

[runner.evil]
cmds = ["echo $EVIL"]
"#,
    );

    let output = p(dir.path(), &["evil"]);
    assert_success(&output);
    let text = stdout(&output);
    assert_eq!(last_stdout_line(&output), "safe; echo INJECTED");
    assert!(!text.lines().any(|line| line.trim() == "INJECTED"));
}

#[test]
fn arguments_with_spaces_remain_one_shell_word() {
    let dir = TempDir::new("expand-args");
    dir.write(
        "p.toml",
        r#"
[runner.args]
cmds = ["printf '[%s]\\n'"]
"#,
    );

    let output = p(dir.path(), &["args", "--", "a b"]);
    assert_success(&output);
    assert_eq!(last_stdout_line(&output), "[a b]");
}

#[test]
fn run_if_does_not_receive_task_arguments() {
    let dir = TempDir::new("expand-run-if");
    dir.write(
        "p.toml",
        r#"
[runner.gated]
cmds = ["echo SHOULD-RUN"]
run_if = "test -f marker"
"#,
    );
    dir.write("marker", "");

    let output = p(dir.path(), &["gated", "--", "--foo"]);
    assert_success(&output);
    assert!(stdout(&output).contains("SHOULD-RUN"));
}

#[test]
fn skip_if_does_not_receive_task_arguments() {
    let dir = TempDir::new("expand-skip-if");
    dir.write(
        "p.toml",
        r#"
[runner.gated]
cmds = ["echo SHOULD-NOT-RUN"]
skip_if = "test -f marker"
"#,
    );
    dir.write("marker", "");

    let output = p(dir.path(), &["gated", "--", "--foo"]);
    assert_success(&output);
    assert!(!stdout(&output).contains("SHOULD-NOT-RUN"));
    assert!(stdout(&output).contains("Skipping"));
}

#[test]
fn finally_does_not_receive_task_arguments() {
    let dir = TempDir::new("expand-finally");
    dir.write(
        "p.toml",
        r#"
[runner.danger]
cmds = ["echo deploying"]
finally = ["p:rm -rf cleanup_target"]
"#,
    );
    dir.mkdir("cleanup_target");
    dir.mkdir("src");
    dir.write("src/important.txt", "keep");

    let output = p(dir.path(), &["danger", "--", "src"]);
    assert_success(&output);
    assert!(dir.exists("src/important.txt"), "task argument reached finally");
    assert!(!dir.exists("cleanup_target"), "finally did not run");
}
