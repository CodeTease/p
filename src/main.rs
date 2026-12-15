mod cli;
mod config;
mod runner;
mod handlers;
mod utils;
mod logger;
mod paths;

use anyhow::{Context, Result};
use clap::Parser;
use cli::Cli;
use handlers::{task, env, list, info};

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let cli = Cli::parse();

    if cli.list {
        list::handle_list()
    } else if cli.info {
        info::handle_info()
    } else if cli.env {
        env::handle_env(&cli)
    } else {
        if let Some(jobs) = cli.jobs {
            rayon::ThreadPoolBuilder::new()
                .num_threads(usize::from(jobs))
                .build_global()
                .context("Failed to configure worker thread pool")?;
        }
        let task_name = cli.task.unwrap_or_else(|| "default".to_string());
        task::handle_runner_entry(task_name, cli.args, cli.dry_run, cli.trace)
    }
}
