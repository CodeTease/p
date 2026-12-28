use anyhow::Result;
use std::env;
use crate::config::{load_config, resolve_dynamic_env};
use crate::runner::graph::TaskGraph;
use crate::runner::run_state::RunState;
use crate::runner::{configured_task_timeout, run_task, RunContext};

pub fn handle_runner_entry(task_name: String, extra_args: Vec<String>, dry_run: bool, trace: bool) -> Result<()> {
    let current_dir = env::current_dir()?;
    let mut config = load_config(&current_dir)?;

    // Validate the reachable dependency graph before executing anything so a
    // typo or cycle fails cleanly and before dynamic env commands run.
    let graph = TaskGraph::build(&config, &task_name)?;

    // Dynamic $(...) values have side effects. Only resolve them when a real
    // task run is about to happen; inspection commands and dry runs stay safe.
    if !dry_run {
        // The invoked task's timeout bounds the resolution commands too.
        let task_timeout = config
            .runner
            .as_ref()
            .and_then(|tasks| tasks.get(&task_name))
            .and_then(configured_task_timeout);
        resolve_dynamic_env(&mut config, task_timeout)?;
    }

    let state = RunState::new();

    // Root task is allowed to print directly to stdout/stderr (capture = false)
    let context = RunContext {
        config: &config,
        graph: &graph,
        state: &state,
        dry_run,
        trace,
    };
    run_task(&task_name, &extra_args, &context, false, 0)
}
