pub mod task;
pub mod cache;
pub mod portable;
pub mod handler;
pub mod common;
pub mod graph;
pub mod run_state;

use anyhow::{Context, Result, bail};
use colored::*;
use shell_words::quote;
use std::collections::HashSet;
use std::time::Duration;
use rayon::prelude::*;
use crate::config::{PavidiConfig, LogStrategy, active_settings, active_shell};
use crate::utils::{
    detect_shell, expand_portable_tokens, expand_positional_args, run_shell_command,
    task_timeout_duration, CaptureMode, PortableToken,
};
use crate::logger::{write_log, Redactor};
use self::graph::TaskGraph;
use self::run_state::{RunState, TaskFailure, TaskKey};
use self::task::RunnerTask;
use self::cache::{is_up_to_date, save_cache};
use self::portable::run_portable_command;
use std::time::Instant;
use std::thread;

#[derive(Default)]
struct TaskSpec {
    cmds: Vec<String>,
    parallel: bool,
    run_if: Option<String>,
    skip_if: Option<String>,
    sources: Option<Vec<String>>,
    outputs: Option<Vec<String>>,
    windows: Option<Vec<String>>,
    linux: Option<Vec<String>>,
    macos: Option<Vec<String>>,
    ignore_failure: bool,
    timeout: Option<u64>,
    retry: Option<u32>,
    retry_delay: Option<u64>,
    finally: Option<Vec<String>>,
}

/// Timeout seconds configured for a task (None when the task leaves it unset).
pub fn configured_task_timeout(task: &RunnerTask) -> Option<u64> {
    TaskSpec::from(task).timeout
}

impl From<&RunnerTask> for TaskSpec {
    fn from(task: &RunnerTask) -> Self {
        match task {
            RunnerTask::Single(command) => TaskSpec {
                cmds: vec![command.clone()],
                ..TaskSpec::default()
            },
            RunnerTask::List(commands) => TaskSpec {
                cmds: commands.clone(),
                ..TaskSpec::default()
            },
            RunnerTask::Full {
                cmds,
                parallel,
                run_if,
                skip_if,
                sources,
                outputs,
                windows,
                linux,
                macos,
                ignore_failure,
                retry,
                retry_delay,
                timeout,
                finally,
                ..
            } => TaskSpec {
                cmds: cmds.clone(),
                parallel: *parallel,
                run_if: run_if.clone(),
                skip_if: skip_if.clone(),
                sources: sources.clone(),
                outputs: outputs.clone(),
                windows: windows.clone(),
                linux: linux.clone(),
                macos: macos.clone(),
                ignore_failure: *ignore_failure,
                timeout: *timeout,
                retry: *retry,
                retry_delay: *retry_delay,
                finally: finally.clone(),
            },
        }
    }
}

#[derive(Clone, Copy)]
struct ExecOpts<'a> {
    capture_output: bool,
    dry_run: bool,
    shell: &'a str,
    timeout: Option<u64>,
    retry: u32,
    retry_delay: u64,
    ignore_failure: bool,
    trace: bool,
    depth: usize,
}

fn execute_command_list(
    task_name: &str,
    cmds: Vec<String>,
    config: &PavidiConfig,
    extra_args: &[String],
    opts: &ExecOpts<'_>,
) -> Result<()> {
    if cmds.is_empty() {
        return Ok(());
    }

    let redactor = Redactor::from_config(config);

    let ExecOpts {
        capture_output,
        dry_run,
        shell: shell_cmd,
        timeout: timeout_sec,
        retry,
        retry_delay,
        ignore_failure,
        trace,
        depth,
    } = *opts;

    // Log configuration
    let log_strategy = active_settings(config).and_then(|settings| settings.log_strategy);
    let log_enabled = log_strategy.unwrap_or(LogStrategy::None) != LogStrategy::None;

    let capture_mode = if capture_output {
        CaptureMode::Buffer
    } else if log_enabled || redactor.has_redactions() {
        // Redaction requires seeing the output before it reaches the terminal.
        CaptureMode::Tee
    } else {
        CaptureMode::Inherit
    };

    let timeout_duration = task_timeout_duration(timeout_sec);

    let retry_delay_duration = Duration::from_secs(retry_delay);

    for cmd in &cmds {
        if trace {
            let indent = "  ".repeat(depth);
            eprintln!(
                "{} {} [TRACE] Raw command: '{}'",
                indent,
                "⚙️".cyan(),
                redactor.redact(cmd)
            );
        }

        // Shell commands receive only positional-argument expansion; the
        // child shell expands environment variables with its own quoting
        // rules. Portable commands are split first and interpolated per token.
        let portable = cmd.trim_start().starts_with("p:");
        let (final_cmd, portable_args): (String, Option<Vec<PortableToken>>) = if portable {
            let args = expand_portable_tokens(cmd, extra_args, &config.env)?;
            let display: Vec<String> = args
                .iter()
                .map(|token| {
                    let mut text = String::new();
                    for seg in &token.segs {
                        if seg.data {
                            text.push_str(&quote(&redactor.redact(&seg.text)));
                        } else {
                            text.push_str(&seg.text);
                        }
                    }
                    text
                })
                .collect();
            (display.join(" "), Some(args))
        } else {
            (expand_positional_args(cmd, extra_args), None)
        };
        let redacted_cmd = redactor.redact(&final_cmd);

        if trace {
            let indent = "  ".repeat(depth);
            eprintln!(
                "{} {} [TRACE] Expanded command: '{}'",
                indent,
                "⚙️".cyan(),
                redacted_cmd
            );
        }

        if dry_run {
            println!(
                "{} [DRY-RUN] Executing: {}",
                "::".yellow(),
                redacted_cmd
            );
            continue;
        }

        if !capture_output {
            println!(
                "{} Executing: {}",
                "::".blue(),
                redacted_cmd
            );
        }

        let mut attempt = 0;
        
        loop {
            let start_time = Instant::now();
            let mut captured_output = String::new();
            let mut exit_code = 0;
            let mut execution_failed = false;
            let mut execution_error = String::new();

            // Dispatch portable commands directly; everything else goes
            // through the selected shell.
            if let Some(args) = &portable_args {
                    if let Err(e) = run_portable_command(args) {
                        execution_failed = true;
                        execution_error = redactor.redact(&e.to_string());
                        exit_code = 1;
                    }
            } else {
                let result = run_shell_command(
                    &final_cmd,
                    &config.env,
                    capture_mode,
                    task_name,
                    shell_cmd,
                    timeout_duration,
                    Some(&redactor),
                );
                
                match result {
                    Ok((code, output)) => {
                        captured_output = output;
                        exit_code = code;
                        if code != 0 {
                            execution_failed = true;
                        }
                    },
                    Err(e) => {
                        execution_failed = true;
                        execution_error = redactor.redact(&e.to_string());
                        exit_code = 1;
                    }
                }
            }

            if trace {
                 let indent = "  ".repeat(depth);
                 eprintln!("{} {} [TRACE] Command finished in {:.2?}. Exit code: {}", indent, "⏱️".cyan(), start_time.elapsed(), exit_code);
            }
            
            if !execution_failed {
                // Success
                if log_enabled
                    && let Ok(Some(path)) = write_log(
                        task_name,
                        &redacted_cmd,
                        &captured_output,
                        config,
                        start_time.elapsed(),
                        exit_code,
                        &config.env,
                    )
                {
                    println!("{} Log saved: {}", "📝".dimmed(), path.display());
                }
                break;
            } else {
                // Failure
                if log_enabled {
                    let log_content = if !execution_error.is_empty() {
                        format!("Execution Error: {}", execution_error)
                    } else {
                        captured_output.clone()
                    };
                        let _ = write_log(task_name, &redacted_cmd, &log_content, config, start_time.elapsed(), exit_code, &config.env);
                }

                if attempt < retry {
                    attempt += 1;
                    if !capture_output {
                        println!("{} Command failed. Retrying ({}/{}) in {}s...", "🔄".yellow(), attempt, retry, retry_delay_duration.as_secs());
                    }
                    thread::sleep(retry_delay_duration);
                    continue;
                } else {
                    // All retries failed
                    if ignore_failure {
                            if !execution_error.is_empty() {
                            log::warn!("{} Command failed but ignored: {}", "⚠️".yellow(), execution_error);
                            } else {
                            log::warn!("{} Command failed but ignored (code {})", "⚠️".yellow(), exit_code);
                            }
                            break;
                    } else {
                            if !execution_error.is_empty() {
                            bail!("❌ Task '{}' failed at: '{}' -> {}", task_name, redacted_cmd, execution_error);
                            } else {
                            bail!("❌ Task '{}' failed at: '{}' -> Exit code {}", task_name, redacted_cmd, exit_code);
                            }
                    }
                }
            }
        } // end loop
    } // end for
    Ok(())
}

#[derive(Clone, Copy)]
pub struct RunContext<'a> {
    pub config: &'a PavidiConfig,
    pub graph: &'a TaskGraph,
    pub state: &'a RunState,
    pub dry_run: bool,
    pub trace: bool,
}

pub fn run_task(
    task_name: &str,
    extra_args: &[String],
    context: &RunContext<'_>,
    capture_output: bool,
    depth: usize,
) -> Result<()> {
    run_task_once(task_name, extra_args, context, capture_output, depth)
        .map_err(anyhow::Error::new)
}

fn run_task_once(
    task_name: &str,
    extra_args: &[String],
    context: &RunContext<'_>,
    capture_output: bool,
    depth: usize,
) -> Result<(), TaskFailure> {
    let key = TaskKey::new(task_name, extra_args);
    context
        .state
        .run_once(key, || {
            execute_task_body(task_name, extra_args, context, capture_output, depth)
        })
}

fn execute_task_body(
    task_name: &str,
    extra_args: &[String],
    context: &RunContext<'_>,
    capture_output: bool,
    depth: usize,
) -> Result<()> {
    let RunContext {
        config,
        graph,
        state: _,
        dry_run,
        trace,
    } = *context;

    if trace {
        let indent = "  ".repeat(depth);
        eprintln!("{} [TRACE] Entering task: {}", indent, task_name.bold());
    }
    let task_start = Instant::now();

    let runner_section = config
        .runner
        .as_ref()
        .context("No [runner] section defined in config")?;
    let task = runner_section
        .get(task_name)
        .with_context(|| format!("Task '{}' not found", task_name))?;

    let TaskSpec {
        cmds,
        parallel: parallel_deps,
        run_if,
        skip_if,
        sources,
        outputs,
        windows,
        linux,
        macos,
        ignore_failure,
        timeout: timeout_sec,
        retry,
        retry_delay,
        finally: finally_cmds,
    } = TaskSpec::from(task);
    let deps = graph.dependencies(task_name).to_vec();

    // 1. Run Dependencies
    if !deps.is_empty() {
        if parallel_deps {
            if !capture_output {
                println!("{} Running dependencies in parallel: {:?}...", "🚀".cyan(), deps);
            }

            // Rayon parallel iterator
            let failures: Vec<TaskFailure> = deps
                .par_iter()
                .filter_map(|dep_name| {
                    // Parallel deps MUST capture output to prevent mixed logs
                    // Note: Depth increments for parallel tasks too, but trace output might be interleaved
                    run_task_once(dep_name, &[], context, true, depth + 1)
                        .err()
                        .map(|failure| {
                            failure.with_context(format!("Dep '{}' failed", dep_name))
                        })
                })
                .collect();

            if !failures.is_empty() {
                let mut reported_origins = HashSet::new();
                for failure in &failures {
                    if reported_origins.insert(failure.origin().clone()) {
                        eprintln!("{} {}", "❌".red(), failure);
                    }
                }
                bail!("Dependency execution failed.");
            }
        } else {
            if !capture_output {
                println!("{} Running dependencies sequentially...", "🔗".blue());
            }
            for dep in deps {
                run_task(&dep, &[], context, capture_output, depth + 1)?;
            }
        }
    }

    // 2. Logic Gates (Conditional Execution)
    // Detect shell (needed for condition checks)
    let shell_cmd = detect_shell(active_shell(config));
    let redactor = Redactor::from_config(config);

    // skip_if
    if let Some(raw_cmd) = skip_if {
        if dry_run {
            println!(
                "{} [DRY-RUN] Would evaluate skip_if: {}",
                "::".yellow(),
                redactor.redact(&raw_cmd)
            );
        } else {
            // Conditions describe the task, not its invocation: user arguments
            // must never be appended to them.
            let cmd = expand_positional_args(&raw_cmd, &[]);
            // Silent execution: Quiet mode captures without printing, and the
            // condition runs under the task's timeout like any other command.
            let (code, _) = run_shell_command(
                &cmd,
                &config.env,
                CaptureMode::Quiet,
                task_name,
                &shell_cmd,
                task_timeout_duration(timeout_sec),
                Some(&redactor),
            )?;

            if trace {
                 eprintln!("{} [TRACE] skip_if check: '{}' -> exit code {}", "  ".repeat(depth), redactor.redact(&cmd), code);
            }

            if code == 0 {
                if !capture_output {
                    println!("{} Skipping task '{}' because 'skip_if' condition met.", "⏭️".yellow(), task_name.bold());
                }
                return Ok(());
            }
        }
    }

    // run_if
    if let Some(raw_cmd) = run_if {
        if dry_run {
            println!(
                "{} [DRY-RUN] Would evaluate run_if: {}",
                "::".yellow(),
                redactor.redact(&raw_cmd)
            );
        } else {
            // Conditions describe the task, not its invocation: user arguments
            // must never be appended to them.
            let cmd = expand_positional_args(&raw_cmd, &[]);
            // Silent execution: Quiet mode captures without printing, and the
            // condition runs under the task's timeout like any other command.
            let (code, _) = run_shell_command(
                &cmd,
                &config.env,
                CaptureMode::Quiet,
                task_name,
                &shell_cmd,
                task_timeout_duration(timeout_sec),
                Some(&redactor),
            )?;

            if trace {
                 eprintln!("{} [TRACE] run_if check: '{}' -> exit code {}", "  ".repeat(depth), redactor.redact(&cmd), code);
            }

            if code != 0 {
                if !capture_output {
                    println!("{} Skipping task '{}' because 'run_if' condition failed.", "⏭️".yellow(), task_name.bold());
                }
                return Ok(());
            }
        }
    }

    // 3. OS Detection & Command Selection (needed before the cache check so
    // the effective command list participates in the hash).
    let os = std::env::consts::OS;
    let os_cmds = match os {
        "windows" => windows.as_ref(),
        "linux" => linux.as_ref(),
        "macos" => macos.as_ref(),
        _ => None,
    };

    if trace {
        let selected = if os_cmds.is_some() { os } else { "default" };
        eprintln!("{} [TRACE] OS Selection: System is '{}'. Selected commands from: '{}'", "  ".repeat(depth), os, selected);
    }

    let cmds = match os_cmds {
        Some(commands) => commands.clone(),
        None => cmds,
    };

    let has_os_config = windows.is_some() || linux.is_some() || macos.is_some();
    if cmds.is_empty() && has_os_config {
         bail!("No commands defined for this OS ({})", os);
    }

    // 4. Check Conditional Execution (Cache Check). A preview never consults
    // or writes the cache, so it always shows what would run.
    if !dry_run
        && let (Some(srcs), Some(outs)) = (&sources, &outputs)
        && is_up_to_date(task_name, srcs, outs, &config.env, &cmds, extra_args, trace)?
    {
        if !capture_output {
            println!("{} Task '{}' is up-to-date. Skipping.", "✨".green(), task_name.bold());
        }
        return Ok(());
    }

    // 5. Execute Main Commands

    if !capture_output && !cmds.is_empty() {
        println!("{} Running task: {}", "⚡".yellow(), task_name.bold());
    }

    let exec_opts = ExecOpts {
        capture_output,
        dry_run,
        shell: &shell_cmd,
        timeout: timeout_sec,
        retry: retry.unwrap_or(0),
        retry_delay: retry_delay.unwrap_or(0),
        ignore_failure,
        trace,
        depth,
    };

    let main_result = execute_command_list(task_name, cmds.clone(), config, extra_args, &exec_opts);

    // 5. Execute Finally Commands
    let mut finally_result = Ok(());
    if let Some(f_cmds) = finally_cmds {
        if !capture_output {
             println!("{} Running cleanup for: {}", "🧹".magenta(), task_name.bold());
        }
        let finally_opts = ExecOpts {
            retry: 0,
            retry_delay: 0,
            ignore_failure: false,
            ..exec_opts
        };
        // Cleanup commands are internal too; a user path must never be
        // appended to an rm-like finally command.
        finally_result = execute_command_list(task_name, f_cmds, config, &[], &finally_opts);
    }
    
    match (main_result, finally_result) {
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
        (Ok(_), Ok(_)) => {
            // Success: update the cache only for a real execution. A dry run
            // must never make the next real run skip.
            if !dry_run
                && let (Some(srcs), Some(_)) = (&sources, &outputs)
            {
                save_cache(task_name, srcs, &config.env, &cmds, extra_args)?;
            }
            if trace {
                 eprintln!("{} [TRACE] Exiting task: {} (Duration: {:.2?})", "  ".repeat(depth), task_name.bold(), task_start.elapsed());
            }
            Ok(())
        }
    }
}
