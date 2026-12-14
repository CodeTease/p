mod support;

use support::{assert_success, p, stdout, TempDir};

const CACHED_TASK: &str = r#"
[runner.build]
cmds = ["echo run >> runs.txt"]
sources = ["src.txt"]
outputs = ["out.txt"]
"#;

fn run_count(dir: &TempDir) -> usize {
    if dir.exists("runs.txt") {
        dir.read("runs.txt").lines().count()
    } else {
        0
    }
}

#[test]
fn unchanged_inputs_skip_the_second_run() {
    let dir = TempDir::new("cache-skip");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    let first = p(dir.path(), &["build"]);
    assert_success(&first);
    assert_eq!(run_count(&dir), 1);

    let second = p(dir.path(), &["build"]);
    assert_success(&second);
    assert_eq!(run_count(&dir), 1);
    assert!(stdout(&second).contains("up-to-date"));
}

#[test]
fn changing_only_commands_invalidates_the_cache() {
    let dir = TempDir::new("cache-commands");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    assert_success(&p(dir.path(), &["build"]));
    assert_eq!(run_count(&dir), 1);

    dir.write(
        "p.toml",
        r#"
[runner.build]
cmds = ["echo changed >> runs.txt"]
sources = ["src.txt"]
outputs = ["out.txt"]
"#,
    );

    let second = p(dir.path(), &["build"]);
    assert_success(&second);
    assert_eq!(run_count(&dir), 2);
}

#[test]
fn changing_a_source_invalidates_the_cache() {
    let dir = TempDir::new("cache-source");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    assert_success(&p(dir.path(), &["build"]));
    dir.write("src.txt", "two");

    assert_success(&p(dir.path(), &["build"]));
    assert_eq!(run_count(&dir), 2);
}

#[test]
fn changing_an_environment_value_invalidates_the_cache() {
    let dir = TempDir::new("cache-env");
    let config = |value: &str| {
        format!(
            r#"
[env]
BUILD_VALUE = "{}"

[runner.build]
cmds = ["echo $BUILD_VALUE >> runs.txt"]
sources = ["src.txt"]
outputs = ["out.txt"]
"#,
            value
        )
    };

    dir.write("p.toml", &config("one"));
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");
    assert_success(&p(dir.path(), &["build"]));

    dir.write("p.toml", &config("two"));
    assert_success(&p(dir.path(), &["build"]));

    assert_eq!(run_count(&dir), 2);
    assert_eq!(dir.read("runs.txt"), "one\ntwo\n");
}

#[test]
fn deleting_an_output_invalidates_the_cache() {
    let dir = TempDir::new("cache-output");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    assert_success(&p(dir.path(), &["build"]));
    std::fs::remove_file(dir.join("out.txt")).unwrap();

    assert_success(&p(dir.path(), &["build"]));
    assert_eq!(run_count(&dir), 2);
}

#[test]
fn dry_run_on_a_clean_tree_writes_nothing_and_does_not_suppress_the_real_run() {
    let dir = TempDir::new("cache-dry-clean");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    let preview = p(dir.path(), &["build", "--dry-run"]);
    assert_success(&preview);
    assert!(stdout(&preview).contains("[DRY-RUN]"));
    assert!(!dir.exists(".p"), "dry run created .p");
    assert_eq!(run_count(&dir), 0);

    let real = p(dir.path(), &["build"]);
    assert_success(&real);
    assert_eq!(run_count(&dir), 1);
}

#[test]
fn dry_run_never_updates_an_existing_cache() {
    let dir = TempDir::new("cache-dry-existing");
    dir.write("p.toml", CACHED_TASK);
    dir.write("src.txt", "one");
    dir.write("out.txt", "artifact");

    assert_success(&p(dir.path(), &["build"]));
    let cache_before = dir.read(".p/cache/build.hash");
    assert_eq!(run_count(&dir), 1);

    // A changed source would normally invalidate the cache; previewing must
    // neither execute the command nor write the new hash.
    dir.write("src.txt", "two");
    let preview = p(dir.path(), &["build", "--dry-run"]);
    assert_success(&preview);
    assert!(stdout(&preview).contains("[DRY-RUN]"));
    assert_eq!(run_count(&dir), 1);
    assert_eq!(dir.read(".p/cache/build.hash"), cache_before);

    let real = p(dir.path(), &["build"]);
    assert_success(&real);
    assert_eq!(run_count(&dir), 2);
}
