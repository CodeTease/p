mod support;

use support::{assert_failure, assert_success, p, stderr, stdout, TempDir};

#[test]
fn mkdir_creates_parents_without_p() {
    let dir = TempDir::new("portable-mkdir");
    dir.write(
        "p.toml",
        r#"
[runner.make]
cmds = ["p:mkdir a/b/c"]
"#,
    );

    let output = p(dir.path(), &["make"]);
    assert_success(&output);
    assert!(dir.exists("a/b/c"));
}

#[test]
fn cat_and_ls_report_missing_paths_as_failures() {
    let dir = TempDir::new("portable-cat-ls");
    dir.write(
        "p.toml",
        r#"
[runner.cat]
cmds = ["p:cat good.txt bad.txt good.txt"]

[runner.ls]
cmds = ["p:ls does-not-exist"]

[runner.cat-empty]
cmds = ["p:cat"]
"#,
    );
    dir.write("good.txt", "GOOD\n");

    let cat = p(dir.path(), &["cat"]);
    assert_failure(&cat);
    assert_eq!(stdout(&cat).matches("GOOD").count(), 2);
    assert!(stderr(&cat).contains("bad.txt"));

    let ls = p(dir.path(), &["ls"]);
    assert_failure(&ls);
    assert!(stderr(&ls).contains("does-not-exist"));

    let empty = p(dir.path(), &["cat-empty"]);
    assert_failure(&empty);
}

#[test]
fn rm_flags_are_exact() {
    let dir = TempDir::new("portable-rm");
    dir.write(
        "p.toml",
        r#"
[runner.remove]
cmds = ["p:rm -rf target"]

[runner.forced]
cmds = ["p:rm -f missing"]

[runner.strict]
cmds = ["p:rm missing"]

[runner.unknown-flag]
cmds = ["p:rm --dry-run target"]
"#,
    );
    dir.mkdir("target");
    dir.write("target/file.txt", "data");

    assert_success(&p(dir.path(), &["remove"]));
    assert!(!dir.exists("target"));

    assert_success(&p(dir.path(), &["forced"]));

    assert_failure(&p(dir.path(), &["strict"]));

    dir.mkdir("target");
    dir.write("target/file.txt", "data");
    let unknown = p(dir.path(), &["unknown-flag"]);
    assert_failure(&unknown);
    assert!(stderr(&unknown).contains("unsupported flag"));
    assert!(dir.exists("target/file.txt"));
}

#[test]
fn cp_and_mv_resolve_multiple_sources_into_a_directory() {
    let dir = TempDir::new("portable-targets");
    dir.write(
        "p.toml",
        r#"
[runner.copy]
cmds = ["p:cp one.txt two.txt dest"]

[runner.move]
cmds = ["p:mv moved.txt dest"]
"#,
    );
    dir.mkdir("dest");
    dir.write("one.txt", "one");
    dir.write("two.txt", "two");
    dir.write("moved.txt", "moved");

    assert_success(&p(dir.path(), &["copy"]));
    assert!(dir.exists("dest/one.txt"));
    assert!(dir.exists("dest/two.txt"));

    assert_success(&p(dir.path(), &["move"]));
    assert!(dir.exists("dest/moved.txt"));
    assert!(!dir.exists("moved.txt"));
}

#[test]
fn multiple_sources_require_a_directory_destination() {
    let dir = TempDir::new("portable-bad-target");
    dir.write(
        "p.toml",
        r#"
[runner.copy]
cmds = ["p:cp one.txt two.txt target.txt"]
"#,
    );
    dir.write("one.txt", "one");
    dir.write("two.txt", "two");

    let output = p(dir.path(), &["copy"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("not a directory"));
    assert!(!dir.exists("target.txt"));
}

#[test]
fn recursive_copy_into_itself_is_rejected_before_writing() {
    let dir = TempDir::new("portable-self-copy");
    dir.write(
        "p.toml",
        r#"
[runner.copy]
cmds = ["p:cp -r a a/sub"]
"#,
    );
    dir.mkdir("a");
    dir.write("a/f.txt", "hi");

    let output = p(dir.path(), &["copy"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("into itself"));
    assert!(!dir.exists("a/sub"));
}

#[test]
fn portable_commands_reject_shell_chaining() {
    let dir = TempDir::new("portable-chain");
    dir.write(
        "p.toml",
        r#"
[runner.chain]
cmds = ["p:mkdir chain && echo done"]
"#,
    );

    let output = p(dir.path(), &["chain"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("shell operator"));
    assert!(!dir.exists("chain"));
    assert!(!dir.exists("&&"));
    assert!(!dir.exists("echo"));
    assert!(!dir.exists("done"));
}

#[test]
fn glob_expansion_is_sorted_and_keeps_unmatched_patterns() {
    let dir = TempDir::new("portable-glob");
    dir.write(
        "p.toml",
        r#"
[runner.sorted]
cmds = ["p:cat *.txt"]

[runner.unmatched]
cmds = ["p:cat *.nomatch"]
"#,
    );
    dir.write("b.txt", "B\n");
    dir.write("a.txt", "A\n");

    let sorted = p(dir.path(), &["sorted"]);
    assert_success(&sorted);
    let text = stdout(&sorted);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[lines.len() - 2], "A");
    assert_eq!(lines[lines.len() - 1], "B");

    let unmatched = p(dir.path(), &["unmatched"]);
    assert_failure(&unmatched);
    assert!(stderr(&unmatched).contains("*.nomatch"));
}
#[test]
fn user_arguments_are_never_glob_expanded() {
    let dir = TempDir::new("portable-arg-glob");
    dir.write(
        "p.toml",
        r#"
[runner.clean]
cmds = ["p:rm -rf $1"]
"#,
    );
    dir.mkdir("sub");
    dir.write("sub/keep.txt", "keep");
    dir.write("keep.txt", "keep");

    let output = p(dir.path(), &["clean", "--", "*"]);
    assert_success(&output);
    assert!(dir.exists("sub/keep.txt"));
    assert!(dir.exists("keep.txt"));
}

#[test]
fn env_values_are_never_glob_expanded() {
    let dir = TempDir::new("portable-env-glob");
    dir.write(
        "p.toml",
        r#"
[env]
VAR = "*.txt"

[runner.show]
cmds = ["p:cat $VAR"]
"#,
    );
    dir.write("a.txt", "A\n");
    dir.write("b.txt", "B\n");
    dir.write("*.txt", "STAR\n");

    let output = p(dir.path(), &["show"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("STAR"), "{text}");
    assert!(!text.contains("\nA\n"), "{text}");
    assert!(!text.contains("\nB\n"), "{text}");
}

#[test]
fn quoted_globs_stay_literal() {
    let dir = TempDir::new("portable-quoted-glob");
    dir.write(
        "p.toml",
        r#"
[runner.show]
cmds = ["p:cat \"*.txt\""]
"#,
    );
    dir.write("a.txt", "A\n");
    dir.write("b.txt", "B\n");

    let output = p(dir.path(), &["show"]);
    assert_failure(&output);
    let text = stdout(&output);
    assert!(!text.contains("\nA\n"), "{text}");
    assert!(!text.contains("\nB\n"), "{text}");
}

#[test]
fn unquoted_pattern_still_expands_behind_env_prefix() {
    let dir = TempDir::new("portable-mixed-glob");
    dir.write(
        "p.toml",
        r#"
[env]
DIR = "d"

[runner.show]
cmds = ["p:cat $DIR/*.txt"]
"#,
    );
    dir.mkdir("d");
    dir.write("d/one.txt", "ONE\n");
    dir.write("d/two.txt", "TWO\n");

    let output = p(dir.path(), &["show"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("ONE"), "{text}");
    assert!(text.contains("TWO"), "{text}");
}
#[test]
fn shell_operators_glued_to_words_are_rejected() {
    let dir = TempDir::new("portable-glued-operator");
    dir.write(
        "p.toml",
        r#"
[runner.bad]
cmds = ["p:mkdir foo&&echo done"]
"#,
    );

    let output = p(dir.path(), &["bad"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("shell operator"));
    assert!(!dir.exists("foo&&echo"));
    assert!(!dir.exists("done"));
}

#[test]
fn portable_command_line_is_quoted_when_displayed() {
    let dir = TempDir::new("portable-quoted-display");
    dir.write(
        "p.toml",
        r#"
[runner.show]
cmds = ["p:cat \"a b\""]
"#,
    );

    let output = p(dir.path(), &["show", "--dry-run"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("p:cat 'a b'"), "{text}");
    assert!(!text.contains("p:cat a b\n"), "{text}");
}

#[cfg(unix)]
#[test]
fn dangling_symlinks_can_be_removed_moved_and_listed() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("portable-dangling");
    dir.write(
        "p.toml",
        r#"
[runner.remove]
cmds = ["p:rm link"]

[runner.move]
cmds = ["p:mv link dest"]

[runner.list]
cmds = ["p:ls link"]
"#,
    );
    dir.mkdir("dest");

    symlink("/nonexistent", dir.join("link")).unwrap();
    assert_success(&p(dir.path(), &["remove"]));
    assert!(!dir.join("link").exists());

    symlink("/nonexistent", dir.join("link")).unwrap();
    assert_success(&p(dir.path(), &["move"]));
    assert!(dir.join("dest/link").symlink_metadata().is_ok());

    symlink("/nonexistent", dir.join("link")).unwrap();
    let listed = p(dir.path(), &["list"]);
    assert_success(&listed);
    assert!(stdout(&listed).contains("link"));
}

#[test]
fn copying_onto_a_hard_link_of_the_source_fails_without_truncating() {
    let dir = TempDir::new("portable-hardlink-copy");
    dir.write(
        "p.toml",
        r#"
[runner.copy]
cmds = ["p:cp a b"]
"#,
    );
    dir.write("a", "DATA\n");
    std::fs::hard_link(dir.join("a"), dir.join("b")).unwrap();

    let output = p(dir.path(), &["copy"]);
    assert_failure(&output);
    assert!(stderr(&output).contains("same file"));
    assert_eq!(dir.read("a"), "DATA\n");
    assert_eq!(dir.read("b"), "DATA\n");
}


