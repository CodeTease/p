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
fn diamond_dependency_runs_each_branch_successfully() {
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
    assert_eq!(dir.read("shared_runs.txt").lines().count(), 2);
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
