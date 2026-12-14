mod support;

use support::{p, stderr, stdout, TempDir};

#[test]
fn parallel_dependencies_bootstrap_the_cache_directory_without_racing() {
    let dir = TempDir::new("parallel-cache-race");
    let dependency_count = 20;
    let iterations = 20;

    let mut config = String::from(
        r#"
[runner.parent]
cmds = ["echo parent"]
parallel = true
deps = [
"#,
    );
    for index in 0..dependency_count {
        config.push_str(&format!("    \"d{}\",\n", index));
    }
    config.push_str("]\n\n");

    for index in 0..dependency_count {
        config.push_str(&format!(
            r#"
[runner.d{index}]
cmds = ["echo built-{index} > out{index}.txt"]
sources = ["src.txt"]
outputs = ["out{index}.txt"]
"#
        ));
    }

    dir.write("p.toml", &config);
    dir.write("src.txt", "source");

    for iteration in 0..iterations {
        let _ = std::fs::remove_dir_all(dir.join(".p"));

        let output = p(dir.path(), &["parent"]);
        assert!(
            output.status.success(),
            "iteration {} failed\nstdout:\n{}\nstderr:\n{}",
            iteration,
            stdout(&output),
            stderr(&output)
        );
    }
}
