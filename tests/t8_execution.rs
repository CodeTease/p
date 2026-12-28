mod support;

use support::{assert_failure, assert_success, p, stderr, stdout, TempDir};

#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
#[test]
fn timeout_fails_within_a_bounded_time() {
    let dir = TempDir::new("exec-timeout");
    dir.write(
        "p.toml",
        r#"
[runner.slow]
cmds = ["sleep 5"]
timeout = 1
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["slow"]);
    let elapsed = started.elapsed();

    assert_failure(&output);
    assert!(
        elapsed < Duration::from_secs(4),
        "timeout took too long: {:?}",
        elapsed
    );
    assert!(stderr(&output).contains("timed out"));
}

#[cfg(unix)]
#[test]
fn background_descendant_holding_pipes_hits_the_task_timeout() {
    let dir = TempDir::new("exec-bg-pipe-timeout");
    dir.write(
        "p.toml",
        r#"
[project]
name = "bg"
log_strategy = "always"

[runner.bg]
timeout = 1
cmds = ["sleep 5 & echo started"]
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["bg"]);
    let elapsed = started.elapsed();

    assert_failure(&output);
    assert!(
        elapsed < Duration::from_secs(4),
        "timeout took too long: {:?}",
        elapsed
    );
    assert!(stderr(&output).contains("timed out"));
    assert!(stdout(&output).contains("started"));
}

#[cfg(unix)]
#[test]
fn background_command_with_detached_streams_returns_immediately() {
    let dir = TempDir::new("exec-bg-detached");
    dir.write(
        "p.toml",
        r#"
[project]
name = "bg"
log_strategy = "always"

[runner.bg]
timeout = 1
cmds = ["sleep 5 >/dev/null 2>&1 & echo launched"]
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["bg"]);
    let elapsed = started.elapsed();

    assert_success(&output);
    assert!(
        elapsed < Duration::from_secs(4),
        "detached background took too long: {:?}",
        elapsed
    );
    assert!(stdout(&output).contains("launched"));
}

#[cfg(unix)]
#[test]
fn invalid_utf8_output_is_captured_without_stopping_the_stream() {
    let dir = TempDir::new("exec-invalid-utf8");
    dir.write(
        "p.toml",
        r#"
[project]
name = "utf8"
log_strategy = "always"

[runner.demo]
cmds = ['printf "x\377y\nAFTER\n"']
"#,
    );

    let output = p(dir.path(), &["demo"]);
    assert_success(&output);
    assert!(
        stdout(&output).lines().any(|line| line == "AFTER"),
        "AFTER never reached the console:\n{}",
        stdout(&output)
    );
}

#[cfg(unix)]
#[test]
fn retry_stops_after_the_command_succeeds() {
    let dir = TempDir::new("exec-retry-success");
    dir.write(
        "fail_twice.sh",
        r#"#!/bin/sh
count=0
[ -f attempts ] && count=$(cat attempts)
count=$((count + 1))
echo "$count" > attempts
[ "$count" -ge 3 ]
"#,
    );
    dir.write(
        "p.toml",
        r#"
[runner.retry]
cmds = ["sh fail_twice.sh"]
retry = 2
retry_delay = 0
"#,
    );

    let output = p(dir.path(), &["retry"]);
    assert_success(&output);
    assert_eq!(dir.read("attempts").trim(), "3");
}

#[cfg(unix)]
#[test]
fn retry_runs_exactly_the_configured_number_of_extra_attempts() {
    let dir = TempDir::new("exec-retry-fail");
    dir.write(
        "always_fail.sh",
        r#"#!/bin/sh
count=0
[ -f attempts ] && count=$(cat attempts)
count=$((count + 1))
echo "$count" > attempts
exit 1
"#,
    );
    dir.write(
        "p.toml",
        r#"
[runner.fail]
cmds = ["sh always_fail.sh"]
retry = 2
retry_delay = 0
"#,
    );

    let output = p(dir.path(), &["fail"]);
    assert_failure(&output);
    assert_eq!(dir.read("attempts").trim(), "3");
}

#[cfg(unix)]
#[test]
fn finally_runs_when_the_main_command_fails() {
    let dir = TempDir::new("exec-finally-failure");
    dir.write("cleanup.sh", "echo cleaned > cleanup-marker\n");
    dir.write(
        "p.toml",
        r#"
[runner.fail]
cmds = ["exit 1"]
finally = ["sh cleanup.sh"]
"#,
    );

    let output = p(dir.path(), &["fail"]);
    assert_failure(&output);
    assert_eq!(dir.read("cleanup-marker").trim(), "cleaned");
}

#[cfg(unix)]
#[test]
fn failing_finally_makes_an_otherwise_successful_task_fail() {
    let dir = TempDir::new("exec-finally-fails");
    dir.write(
        "p.toml",
        r#"
[runner.task]
cmds = ["true"]
finally = ["exit 1"]
"#,
    );

    let output = p(dir.path(), &["task"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("exit 1") || stderr(&output).contains("Exit code"));
}

#[cfg(unix)]
#[test]
fn finally_does_not_run_when_a_condition_skips_the_task() {
    let dir = TempDir::new("exec-finally-skip");
    dir.write("cleanup.sh", "echo cleaned > cleanup-marker\n");
    dir.write(
        "p.toml",
        r#"
[runner.skip]
cmds = ["echo main"]
skip_if = "true"
finally = ["sh cleanup.sh"]
"#,
    );

    let output = p(dir.path(), &["skip"]);
    assert_success(&output);
    assert!(!dir.exists("cleanup-marker"));
}

#[cfg(unix)]
#[test]
fn condition_output_stays_off_the_console() {
    let dir = TempDir::new("exec-condition-quiet");
    dir.write(
        "p.toml",
        r#"
[runner.gated]
cmds = ["echo MAIN-RAN"]
run_if = "echo CONDITION-OUTPUT && true"

[runner.skipped]
cmds = ["echo SHOULD-NOT-RUN"]
skip_if = "echo SKIPCOND && false"
"#,
    );

    let gated = p(dir.path(), &["gated"]);
    assert_success(&gated);
    let text = stdout(&gated);
    assert!(text.contains("MAIN-RAN"), "{text}");
    assert!(!text.contains("CONDITION-OUTPUT"), "{text}");

    let skipped = p(dir.path(), &["skipped"]);
    assert_success(&skipped);
    let text = stdout(&skipped);
    assert!(text.contains("SHOULD-NOT-RUN"), "{text}");
    assert!(!text.contains("SKIPCOND"), "{text}");
}

#[cfg(unix)]
#[test]
fn condition_timeout_respects_the_task_timeout() {
    let dir = TempDir::new("exec-condition-timeout");
    dir.write(
        "p.toml",
        r#"
[runner.gated]
cmds = ["echo MAIN-RAN"]
run_if = "sleep 5"
timeout = 1
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["gated"]);
    let elapsed = started.elapsed();

    assert_failure(&output);
    assert!(
        elapsed < Duration::from_secs(4),
        "condition timeout took too long: {:?}",
        elapsed
    );
    assert!(stderr(&output).contains("timed out"));
}

#[cfg(unix)]
#[test]
fn timeout_and_retry_do_not_duplicate_marker_writes() {
    let dir = TempDir::new("exec-timeout-retry");
    dir.write(
        "slow_marker.sh",
        r#"#!/bin/sh
echo attempt >> marker.txt
sleep 5
"#,
    );
    dir.write(
        "p.toml",
        r#"
[runner.slow]
cmds = ["sh slow_marker.sh"]
timeout = 1
retry = 1
retry_delay = 0
"#,
    );

    let started = Instant::now();
    let output = p(dir.path(), &["slow"]);
    let elapsed = started.elapsed();

    assert_failure(&output);
    assert!(
        elapsed < Duration::from_secs(5),
        "timeout retries took too long: {:?}",
        elapsed
    );
    assert_eq!(dir.read("marker.txt").lines().count(), 2);
}
