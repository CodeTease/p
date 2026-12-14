use anyhow::{Context, Result, bail};
use colored::*;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::env;
use log::{info, error};
use wait_timeout::ChildExt;
use std::time::Duration;
use std::io::{BufReader, BufRead};
use regex::Regex;
use std::thread;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CaptureMode {
    Inherit,
    Buffer,
    Tee,
}

/// Replace `$1`, `$2`, ... and `$@` in a shell command template.
///
/// Environment variables are deliberately left untouched: the child shell
/// already receives the config environment and performs expansion with the
/// correct quoting rules. Fallback for args: when no placeholders are found,
/// append the arguments to the end.
pub fn expand_positional_args(cmd_template: &str, args: &[String]) -> String {
    let mut expanded = cmd_template.to_string();
    let mut replaced_args = false;

    // 0. Argument Splat ($@)
    // If the command contains $@, replace it with all arguments joined by space
    if expanded.contains("$@") {
        expanded = expanded.replace("$@", &args.join(" "));
        replaced_args = true;
    }

    // 1. Argument Substitution ($1, $2...)
    if !args.is_empty() {
        for (i, arg) in args.iter().enumerate() {
            let placeholder = format!("${}", i + 1);
            if expanded.contains(&placeholder) {
                expanded = expanded.replace(&placeholder, arg);
                replaced_args = true;
            }
        }

        // Backward Compatibility: Append if no placeholders used (neither $@ nor $N)
        if !replaced_args {
            expanded.push(' ');
            expanded.push_str(&args.join(" "));
        }
    }

    expanded
}

/// Expand `${VAR}`/`$VAR` inside one already-split portable argument.
///
/// Portable commands do not run through a shell, so this is the only place
/// environment values are applied. The result is never re-split, which keeps
/// spaces and metacharacters inside a single argument.
pub fn interpolate_env_token(token: &str, env_vars: &HashMap<String, String>) -> String {
    let re = Regex::new(r"\$\{([a-zA-Z_][a-zA-Z0-9_]*)\}|\$([a-zA-Z_][a-zA-Z0-9_]*)").unwrap();

    re.replace_all(token, |caps: &regex::Captures| {
        let key = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        match env_vars.get(key) {
            Some(val) => val.to_string(),
            None => caps.get(0).unwrap().as_str().to_string(),
        }
    })
    .to_string()
}

/// Prepare a portable command for dispatch: expand positional arguments,
/// split with shell-word rules, then interpolate environment placeholders per
/// token without re-splitting.
pub fn expand_portable_command(
    cmd_str: &str,
    args: &[String],
    env_vars: &HashMap<String, String>,
) -> Result<Vec<String>> {
    let expanded = expand_positional_args(cmd_str, args);
    let tokens = shell_words::split(&expanded).context("Failed to parse portable command arguments")?;
    Ok(tokens
        .iter()
        .map(|token| interpolate_env_token(token, env_vars))
        .collect())
}

pub fn run_shell_command(
    cmd_str: &str, 
    env_vars: &HashMap<String, String>, 
    mode: CaptureMode,
    task_label: &str,
    shell_cmd: &str,
    timeout: Option<Duration>
) -> Result<(i32, String)> {
    let flag = if shell_cmd.contains("cmd") && !shell_cmd.contains("sh") { 
        "/C" 
    } else { 
        "-c" 
    };

    let mut command = Command::new(shell_cmd);
    command.arg(flag)
           .arg(cmd_str)
           .envs(env_vars)
           .stdin(Stdio::inherit()); 

    match mode {
        CaptureMode::Inherit => {
            command.stdout(Stdio::inherit());
            command.stderr(Stdio::inherit());
        },
        CaptureMode::Buffer | CaptureMode::Tee => {
            command.stdout(Stdio::piped());
            command.stderr(Stdio::piped());
        }
    }

    let mut child = command.spawn().context("Failed to spawn shell process")?;
    
    // For logging (merged)
    let captured_log = Arc::new(Mutex::new(String::new()));
    
    // For Buffer mode printing (separated)
    let captured_stdout = if mode == CaptureMode::Buffer { Some(Arc::new(Mutex::new(String::new()))) } else { None };
    let captured_stderr = if mode == CaptureMode::Buffer { Some(Arc::new(Mutex::new(String::new()))) } else { None };

    let mut threads = vec![];

    if mode != CaptureMode::Inherit {
        if let Some(stdout) = child.stdout.take() {
            let log_clone = captured_log.clone();
            let buf_clone = captured_stdout.clone();
            let mode_clone = mode;
            threads.push(thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    if let Ok(l) = line {
                        if mode_clone == CaptureMode::Tee {
                            println!("{}", l);
                        }
                        
                        let mut g_log = log_clone.lock().unwrap();
                        g_log.push_str(&l);
                        g_log.push('\n');

                        if let Some(buf) = &buf_clone {
                            let mut g_buf = buf.lock().unwrap();
                            g_buf.push_str(&l);
                            g_buf.push('\n');
                        }
                    }
                }
            }));
        }
        
        if let Some(stderr) = child.stderr.take() {
            let log_clone = captured_log.clone();
            let buf_clone = captured_stderr.clone();
            let mode_clone = mode;
            threads.push(thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    if let Ok(l) = line {
                        if mode_clone == CaptureMode::Tee {
                            eprintln!("{}", l);
                        }

                        let mut g_log = log_clone.lock().unwrap();
                        g_log.push_str(&l);
                        g_log.push('\n');

                        if let Some(buf) = &buf_clone {
                            let mut g_buf = buf.lock().unwrap();
                            g_buf.push_str(&l);
                            g_buf.push('\n');
                        }
                    }
                }
            }));
        }
    }

    let status = match timeout {
        Some(t) => {
            match child.wait_timeout(t).context("Failed to wait on child")? {
                Some(status) => status,
                None => {
                    let _ = child.kill();
                    child.wait().context("Failed to wait on killed child")?;
                    bail!("Execution timed out after {:?}", t);
                }
            }
        },
        None => child.wait().context("Failed to wait on child")?,
    };

    // Wait for readers to finish
    for t in threads {
        let _ = t.join();
    }

    let final_log = if mode != CaptureMode::Inherit {
        let log = captured_log.lock().unwrap().clone();

        if mode == CaptureMode::Buffer {
             if let Some(stdout_buf) = captured_stdout {
                 let s = stdout_buf.lock().unwrap();
                 if !s.trim().is_empty() {
                     info!("[{}] {}", task_label.cyan(), s.trim());
                 }
             }
             if let Some(stderr_buf) = captured_stderr {
                 let s = stderr_buf.lock().unwrap();
                 if !s.trim().is_empty() {
                     error!("[{}] {}", task_label.red(), s.trim());
                 }
             }
        }
        log
    } else {
        String::new()
    };

    let code = status.code().unwrap_or(1);
    
    if !status.success() {
         return Ok((code, final_log));
    }

    Ok((0, final_log))
}

pub fn detect_shell(config_shell: Option<&String>) -> String {
    if let Some(s) = config_shell {
        return s.clone();
    }
    
    if let Ok(s) = env::var("SHELL") {
        return s;
    }

    if cfg!(windows) {
        if which::which("powershell").is_ok() {
            "powershell".to_string() 
        } else if which::which("pwsh").is_ok() {
            "pwsh".to_string() 
        } else {
            "cmd".to_string() 
        }
    } else {
        "sh".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_positional_args_legacy_append() {
        let cmd = "echo hello";
        let args = vec!["world".to_string()];
        let expanded = expand_positional_args(cmd, &args);
        assert_eq!(expanded, "echo hello world");
    }

    #[test]
    fn test_expand_positional_args_positional() {
        let cmd = "echo $1 $2";
        let args = vec!["hello".to_string(), "world".to_string()];
        let expanded = expand_positional_args(cmd, &args);
        assert_eq!(expanded, "echo hello world");
    }

    #[test]
    fn test_expand_positional_args_splat() {
        let cmd = "echo $@ end";
        let args = vec!["hello".to_string(), "world".to_string()];
        let expanded = expand_positional_args(cmd, &args);
        assert_eq!(expanded, "echo hello world end");
    }

    #[test]
    fn test_expand_positional_args_splat_no_args() {
        let cmd = "echo $@ end";
        let expanded = expand_positional_args(cmd, &[]);
        assert_eq!(expanded, "echo  end");
    }

    #[test]
    fn test_expand_positional_args_splat_overrides_append() {
        let cmd = "echo $@";
        let args = vec!["hello".to_string()];
        let expanded = expand_positional_args(cmd, &args);
        assert_eq!(expanded, "echo hello");
        // Should NOT be "echo hello hello"
    }

    #[test]
    fn test_shell_env_vars_are_left_to_the_shell() {
        let cmd = "echo $MY_VAR '$ALSO_MY_VAR'";
        let expanded = expand_positional_args(cmd, &[]);
        assert_eq!(expanded, cmd);
    }

    #[test]
    fn test_portable_env_interpolation_is_token_wise() {
        let mut env = HashMap::new();
        env.insert("MY_VAR".to_string(), "value with spaces".to_string());

        let expanded = expand_portable_command("p:cat $MY_VAR", &[], &env).unwrap();
        assert_eq!(expanded, vec!["p:cat", "value with spaces"]);
    }

    #[test]
    fn test_portable_positional_and_env_interpolation() {
        let mut env = HashMap::new();
        env.insert("MY_VAR".to_string(), "value".to_string());

        let args = vec!["arg1".to_string()];
        let expanded = expand_portable_command("p:cat $1 $MY_VAR", &args, &env).unwrap();
        assert_eq!(expanded, vec!["p:cat", "arg1", "value"]);
    }
}
