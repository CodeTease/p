use anyhow::{Context, Result, bail};
use std::env;
use crate::config::{load_config, resolve_dynamic_env};
use crate::runner::{recursive_runner, CallStack, RunOptions};

pub fn handle_runner_entry(task_name: String, extra_args: Vec<String>, dry_run: bool, trace: bool) -> Result<()> {
    let current_dir = env::current_dir()?;
    let mut config = load_config(&current_dir)?;

    let runner_section = config.runner.as_ref().context("No [runner] section defined in config")?;
    if !runner_section.contains_key(&task_name) {
        bail!("Task '{}' not found", task_name);
    }

    // Validate the whole dependency graph before executing anything so a typo
    // fails cleanly instead of panicking halfway through a run.
    for (name, task) in runner_section {
        for dependency in task.dependencies() {
            if !runner_section.contains_key(dependency) {
                bail!(
                    "Task '{}' depends on '{}', which was not found",
                    name,
                    dependency
                );
            }
        }
    }

    // Dynamic $(...) values have side effects. Only resolve them when a real
    // task run is about to happen; inspection commands and dry runs stay safe.
    if !dry_run {
        resolve_dynamic_env(&mut config)?;
    }

    let mut call_stack = CallStack::new();

    // Root task is allowed to print directly to stdout/stderr (capture = false)
    let options = RunOptions {
        config: &config,
        capture_output: false,
        dry_run,
        trace,
    };
    recursive_runner(&task_name, options, &mut call_stack, &extra_args, 0)
}
