mod support;

use support::{assert_failure, assert_success, p, stderr, stdout, TempDir};

#[test]
fn missing_dependency_returns_an_error_instead_of_panicking() {
    let dir = TempDir::new("deps-missing");
    dir.write(
        "p.toml",
        r#"
[runner.broken]
cmds = ["echo never"]
deps = ["typo"]
"#,
    );

    let output = p(dir.path(), &["broken"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("not found"), "unexpected error: {error}");
    assert!(!error.contains("panicked"), "missing dependency panicked: {error}");
    assert!(!stdout(&output).contains("never"));
}

#[test]
fn circular_dependency_is_reported() {
    let dir = TempDir::new("deps-cycle");
    dir.write(
        "p.toml",
        r#"
[runner.a]
cmds = ["echo a"]
deps = ["b"]

[runner.b]
cmds = ["echo b"]
deps = ["a"]
"#,
    );

    let output = p(dir.path(), &["a"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(
        error.contains("Circular dependency"),
        "unexpected error: {error}"
    );
    assert!(!error.contains("panicked"));
}

#[test]
fn circular_dependency_reports_its_chain_before_dynamic_env_runs() {
    let dir = TempDir::new("deps-cycle-chain");
    dir.write(
        "p.toml",
        r#"
[env]
TRIGGER = "$(touch marker && echo resolved)"

[runner.a]
cmds = ["echo a"]
deps = ["b"]

[runner.b]
cmds = ["echo b"]
deps = ["c"]

[runner.c]
cmds = ["echo c"]
deps = ["a"]
"#,
    );

    let output = p(dir.path(), &["a"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("Circular dependency detected"), "{error}");
    assert!(error.contains("a -> b -> c -> a"), "{error}");
    assert!(!dir.exists("marker"), "dynamic env ran for an invalid graph");
    assert!(!stdout(&output).contains("echo a"));
}

#[test]
fn invalid_unreachable_task_does_not_block_a_valid_target() {
    let dir = TempDir::new("deps-unreachable");
    dir.write(
        "p.toml",
        r#"
[runner.good]
cmds = ["echo good"]

[runner.bad]
cmds = ["echo bad"]
deps = ["missing"]

[runner.loop-a]
cmds = ["echo loop-a"]
deps = ["loop-b"]

[runner.loop-b]
cmds = ["echo loop-b"]
deps = ["loop-a"]
"#,
    );

    let output = p(dir.path(), &["good"]);
    assert_success(&output);
    assert!(stdout(&output).contains("good"));
}

#[test]
fn parallel_failures_report_every_dependency_and_skip_the_cache() {
    let dir = TempDir::new("deps-parallel");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent-ran"]
deps = ["bad-one", "bad-two"]
parallel = true
sources = ["src.txt"]
outputs = ["parent.out"]

[runner.bad-one]
cmds = ["exit 1"]

[runner.bad-two]
cmds = ["exit 2"]
"#,
    );
    dir.write("src.txt", "source");
    dir.write("parent.out", "artifact");

    let output = p(dir.path(), &["parent"]);
    assert_failure(&output);
    let error = stderr(&output);
    assert!(error.contains("bad-one"), "missing bad-one: {error}");
    assert!(error.contains("bad-two"), "missing bad-two: {error}");
    assert!(error.contains("Dependency execution failed"));
    assert!(!stdout(&output).contains("parent-ran"));
    assert!(!dir.exists(".p/cache/parent.hash"));
}

#[test]
fn jobs_option_runs_parallel_dependencies_with_shared_tasks_once() {
    let dir = TempDir::new("deps-jobs");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent"]
deps = ["left", "right"]
parallel = true

[runner.left]
cmds = ["echo left > left.txt"]
deps = ["shared"]

[runner.right]
cmds = ["echo right > right.txt"]
deps = ["shared"]

[runner.shared]
cmds = ["echo shared >> shared_runs.txt"]
"#,
    );

    for args in [
        &["parent", "-j", "1"][..],
        &["parent", "--jobs", "2"][..],
    ] {
        let _ = std::fs::remove_file(dir.join("shared_runs.txt"));
        let output = p(dir.path(), args);
        assert_success(&output);
        assert!(stdout(&output).contains("parent"));
        assert_eq!(dir.read("shared_runs.txt").lines().count(), 1);
        assert_eq!(dir.read("left.txt").trim(), "left");
        assert_eq!(dir.read("right.txt").trim(), "right");
    }
}

#[cfg(unix)]
#[test]
fn one_job_prevents_parallel_dependencies_from_overlapping() {
    let dir = TempDir::new("deps-jobs-serial");
    dir.write(
        "overlap.sh",
        r#"if mkdir lock 2>/dev/null; then
  sleep 0.3
  rmdir lock
else
  echo overlap >> overlap.txt
fi
"#,
    );
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent"]
deps = ["a", "b"]
parallel = true

[runner.a]
cmds = ["sh overlap.sh"]

[runner.b]
cmds = ["sh overlap.sh"]
"#,
    );

    let output = p(dir.path(), &["parent", "--jobs", "1"]);
    assert_success(&output);
    assert!(!dir.exists("overlap.txt"), "parallel tasks overlapped with -j 1");
}

#[test]
fn diamond_dependency_runs_the_shared_task_once() {
    let dir = TempDir::new("deps-diamond");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent"]
deps = ["left", "right"]
parallel = true

[runner.left]
cmds = ["echo left"]
deps = ["shared"]

[runner.right]
cmds = ["echo right"]
deps = ["shared"]

[runner.shared]
cmds = ["echo shared >> shared_runs.txt"]
"#,
    );

    let output = p(dir.path(), &["parent"]);
    assert_success(&output);
    assert!(stdout(&output).contains("parent"));
    assert_eq!(dir.read("shared_runs.txt").lines().count(), 1);
}

#[test]
fn sequential_diamond_dependency_runs_the_shared_task_once() {
    let dir = TempDir::new("deps-diamond-sequential");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent"]
deps = ["left", "right"]

[runner.left]
cmds = ["echo left"]
deps = ["shared"]

[runner.right]
cmds = ["echo right"]
deps = ["shared"]

[runner.shared]
cmds = ["echo shared >> shared_runs.txt"]
"#,
    );

    let output = p(dir.path(), &["parent"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("left"), "{text}");
    assert!(text.contains("right"), "{text}");
    assert!(text.contains("parent"), "{text}");
    assert_eq!(dir.read("shared_runs.txt").lines().count(), 1);
}

#[test]
fn shared_dependency_condition_is_evaluated_once() {
    let dir = TempDir::new("deps-shared-condition");
    dir.write(
        "condition.sh",
        "echo checked >> condition_runs.txt\nexit 1\n",
    );
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent-ran"]
deps = ["left", "right"]
parallel = true

[runner.left]
cmds = ["echo left-ran"]
deps = ["shared"]
finally = ["echo left-cleanup > left-cleanup.txt"]

[runner.right]
cmds = ["echo right-ran"]
deps = ["shared"]
finally = ["echo right-cleanup > right-cleanup.txt"]

[runner.shared]
cmds = ["echo shared-ran >> shared_runs.txt"]
run_if = "sh condition.sh"
"#,
    );

    let output = p(dir.path(), &["parent"]);
    assert_success(&output);
    assert_eq!(dir.read("condition_runs.txt").lines().count(), 1);
    assert!(!dir.exists("shared_runs.txt"));
    let text = stdout(&output);
    assert!(text.contains("left-ran"), "{text}");
    assert!(text.contains("right-ran"), "{text}");
    assert!(text.contains("parent-ran"), "{text}");
}

#[test]
fn shared_dependency_failure_stops_every_branch() {
    let dir = TempDir::new("deps-shared-failure");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent-ran"]
deps = ["left", "right"]
parallel = true

[runner.left]
cmds = ["echo left-ran"]
deps = ["shared"]

[runner.right]
cmds = ["echo right-ran"]
deps = ["shared"]

[runner.shared]
cmds = ["echo shared-ran >> shared_runs.txt", "exit 1"]
"#,
    );

    let output = p(dir.path(), &["parent"]);
    assert_failure(&output);
    assert_eq!(dir.read("shared_runs.txt").lines().count(), 1);
    let text = stdout(&output);
    assert!(!text.contains("left-ran"), "{text}");
    assert!(!text.contains("right-ran"), "{text}");
    assert!(!text.contains("parent-ran"), "{text}");
    assert!(!dir.exists("left-cleanup.txt"));
    assert!(!dir.exists("right-cleanup.txt"));
    let error = stderr(&output);
    assert!(error.contains("shared"), "{error}");
    assert_eq!(
        error.matches("Task 'shared' failed").count(),
        1,
        "shared failure was reported more than once: {error}"
    );
}

#[test]
fn dry_run_previews_a_shared_dependency_once() {
    let dir = TempDir::new("deps-dry-run-diamond");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent"]
deps = ["left", "right"]
parallel = true

[runner.left]
cmds = ["echo left"]
deps = ["shared"]

[runner.right]
cmds = ["echo right"]
deps = ["shared"]

[runner.shared]
cmds = ["echo shared"]
"#,
    );

    let output = p(dir.path(), &["parent", "--dry-run"]);
    assert_success(&output);
    let text = stdout(&output);
    assert_eq!(text.matches("Executing: echo shared").count(), 1, "{text}");
    assert_eq!(text.matches("Executing: echo left").count(), 1, "{text}");
    assert_eq!(text.matches("Executing: echo right").count(), 1, "{text}");
}

#[test]
fn dependency_that_skips_itself_still_allows_the_parent_to_run() {
    let dir = TempDir::new("deps-skip");
    dir.write(
        "p.toml",
        r#"
[runner.parent]
cmds = ["echo parent-ran"]
deps = ["skipped"]

[runner.skipped]
cmds = ["echo dependency-ran"]
run_if = "false"
"#,
    );

    let output = p(dir.path(), &["parent"]);
    assert_success(&output);
    assert!(stdout(&output).contains("parent-ran"));
    assert!(!stdout(&output).contains("dependency-ran"));
}
