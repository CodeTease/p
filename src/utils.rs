use anyhow::{Context, Result, bail};
use colored::*;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::env;
use wait_timeout::ChildExt;
use std::time::Duration;
use std::io::{BufReader, BufRead, Read};
use regex::Regex;
use std::thread;
use std::sync::{Arc, LazyLock, Mutex};
use crate::logger::Redactor;

static ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$\{([a-zA-Z_][a-zA-Z0-9_]*)\}|\$([a-zA-Z_][a-zA-Z0-9_]*)").unwrap()
});

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CaptureMode {
    Inherit,
    Buffer,
    Tee,
    /// Capture like `Buffer`, but never echo anything to the console and
    /// report only standard output. Used for internal commands (dynamic env
    /// resolution, conditions) whose output must stay out of the terminal.
    Quiet,
}

/// Replace `$1`, `$2`, ... and `$@` in a shell command template.
///
/// Environment variables are deliberately left untouched: the child shell
/// already receives the config environment and performs expansion with the
/// correct quoting rules. Fallback for args: when no placeholders are found,
/// append the arguments to the end.
pub fn expand_positional_args(cmd_template: &str, args: &[String]) -> String {
    let chars: Vec<char> = cmd_template.chars().collect();
    let mut expanded = String::with_capacity(cmd_template.len());
    let mut replaced_args = false;
    let mut quote: Option<char> = None;
    let mut index = 0;

    while index < chars.len() {
        let ch = chars[index];

        match quote {
            Some('\'') => {
                expanded.push(ch);
                if ch == '\'' {
                    quote = None;
                }
                index += 1;
            }
            Some('"') => {
                if ch == '\\' && index + 1 < chars.len() {
                    expanded.push(ch);
                    expanded.push(chars[index + 1]);
                    index += 2;
                } else if ch == '"' {
                    quote = None;
                    expanded.push(ch);
                    index += 1;
                } else if ch == '$' {
                    if let Some((next, replaced)) =
                        substitute_positional(&chars, index, args, QuoteContext::Double, &mut expanded)
                    {
                        replaced_args |= replaced;
                        index = next;
                    } else {
                        expanded.push(ch);
                        index += 1;
                    }
                } else {
                    expanded.push(ch);
                    index += 1;
                }
            }
            _ => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    expanded.push(ch);
                    index += 1;
                } else if ch == '\\' && index + 1 < chars.len() {
                    expanded.push(ch);
                    expanded.push(chars[index + 1]);
                    index += 2;
                } else if ch == '$' {
                    if let Some((next, replaced)) =
                        substitute_positional(&chars, index, args, QuoteContext::None, &mut expanded)
                    {
                        replaced_args |= replaced;
                        index = next;
                    } else {
                        expanded.push(ch);
                        index += 1;
                    }
                } else {
                    expanded.push(ch);
                    index += 1;
                }
            }
        }
    }

    // Backward Compatibility: append when no placeholder was used. Arguments
    // are shell-quoted so each one remains a single word.
    if !replaced_args {
        for arg in args {
            expanded.push(' ');
            expanded.push_str(&shell_words::quote(arg));
        }
    }

    expanded
}

#[derive(Clone, Copy)]
enum QuoteContext {
    None,
    Double,
}

/// Try to substitute `$N` or `$@` starting at `start` (which points to `$`).
/// Returns the next index and whether a substitution happened.
fn substitute_positional(
    chars: &[char],
    start: usize,
    args: &[String],
    context: QuoteContext,
    output: &mut String,
) -> Option<(usize, bool)> {
    let next = *chars.get(start + 1)?;

    if next == '@' {
        for (index, arg) in args.iter().enumerate() {
            if index > 0 {
                output.push(' ');
            }
            push_argument(arg, context, output);
        }
        return Some((start + 2, true));
    }

    if next.is_ascii_digit() {
        // Match digits greedily so $10 means the tenth argument, not $1 + "0".
        let mut end = start + 1;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
        let digits: String = chars[start + 1..end].iter().collect();
        if let Ok(position) = digits.parse::<usize>()
            && (1..=args.len()).contains(&position)
        {
            push_argument(&args[position - 1], context, output);
            return Some((end, true));
        }
        // $0, or a position beyond the supplied arguments: leave it literal.
        return None;
    }

    None
}

fn push_argument(arg: &str, context: QuoteContext, output: &mut String) {
    match context {
        QuoteContext::None => output.push_str(&shell_words::quote(arg)),
        QuoteContext::Double => output.push_str(&escape_for_double_quotes(arg)),
    }
}

fn escape_for_double_quotes(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Expand `${VAR}`/`$VAR` inside one already-split portable argument.
///
/// Portable commands do not run through a shell, so this is the only place
/// environment values are applied. The result is never re-split, which keeps
/// spaces and metacharacters inside a single argument.
pub fn interpolate_env_token(token: &str, env_vars: &HashMap<String, String>) -> String {
    ENV_RE
        .replace_all(token, |caps: &regex::Captures| {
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

/// Read one child stream, redact it, optionally tee it to the terminal, and
/// accumulate it for logging and buffer-mode reporting.
fn pump<R: Read + Send + 'static>(
    reader: R,
    is_stderr: bool,
    mode: CaptureMode,
    log: Arc<Mutex<String>>,
    buffer: Option<Arc<Mutex<String>>>,
    redactor: Option<Redactor>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.lines().map_while(Result::ok) {
            let line = match &redactor {
                Some(redactor) => redactor.redact(&line),
                None => line,
            };

            if mode == CaptureMode::Tee {
                if is_stderr {
                    eprintln!("{}", line);
                } else {
                    println!("{}", line);
                }
            }

            let mut log = log.lock().unwrap();
            log.push_str(&line);
            log.push('\n');

            if let Some(buffer) = &buffer {
                let mut buffer = buffer.lock().unwrap();
                buffer.push_str(&line);
                buffer.push('\n');
            }
        }
    })
}

/// Seconds -> duration using the runner's timeout rules: 0 disables the
/// timeout, an unset task timeout falls back to the 30-minute default.
pub fn task_timeout_duration(timeout_sec: Option<u64>) -> Option<Duration> {
    match timeout_sec {
        Some(0) => None,
        Some(secs) => Some(Duration::from_secs(secs)),
        None => Some(Duration::from_secs(1800)),
    }
}

pub fn run_shell_command(
    cmd_str: &str,
    env_vars: &HashMap<String, String>,
    mode: CaptureMode,
    task_label: &str,
    shell_cmd: &str,
    timeout: Option<Duration>,
    redactor: Option<&Redactor>,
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

    // Put the shell in its own process group so a timeout can terminate the
    // shell and any children it spawned instead of leaving them holding the
    // pipe open after the parent has been killed.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    match mode {
        CaptureMode::Inherit => {
            command.stdout(Stdio::inherit());
            command.stderr(Stdio::inherit());
        },
        CaptureMode::Buffer | CaptureMode::Tee | CaptureMode::Quiet => {
            command.stdout(Stdio::piped());
            command.stderr(Stdio::piped());
        }
    }

    let mut child = command.spawn().context("Failed to spawn shell process")?;
    
    // For logging (merged)
    let captured_log = Arc::new(Mutex::new(String::new()));
    
    // For Buffer mode printing (separated); Quiet keeps stdout for its value.
    let capture_separate = matches!(mode, CaptureMode::Buffer | CaptureMode::Quiet);
    let captured_stdout = if capture_separate { Some(Arc::new(Mutex::new(String::new()))) } else { None };
    let captured_stderr = if capture_separate { Some(Arc::new(Mutex::new(String::new()))) } else { None };

    let mut threads = vec![];

    if mode != CaptureMode::Inherit {
        if let Some(stdout) = child.stdout.take() {
            threads.push(pump(
                stdout,
                false,
                mode,
                captured_log.clone(),
                captured_stdout.clone(),
                redactor.cloned(),
            ));
        }

        if let Some(stderr) = child.stderr.take() {
            threads.push(pump(
                stderr,
                true,
                mode,
                captured_log.clone(),
                captured_stderr.clone(),
                redactor.cloned(),
            ));
        }
    }

    let status = match timeout {
        Some(t) => {
            match child.wait_timeout(t).context("Failed to wait on child")? {
                Some(status) => status,
                None => {
                    #[cfg(unix)]
                    {
                        // Negative pid targets the whole process group.
                        unsafe {
                            libc::kill(-(child.id() as i32), libc::SIGKILL);
                        }
                    }
                    let _ = child.kill();
                    child.wait().context("Failed to wait on killed child")?;

                    // With the group terminated the readers reach EOF; join so
                    // no thread keeps writing to the terminal after the task
                    // reports a timeout.
                    #[cfg(unix)]
                    for thread in threads {
                        let _ = thread.join();
                    }
                    #[cfg(not(unix))]
                    drop(threads);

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

    let final_log = if mode == CaptureMode::Quiet {
        // Internal commands report standard output only and never echo to
        // the console; callers redact anything they display.
        captured_stdout
            .as_ref()
            .map(|buf| buf.lock().unwrap().clone())
            .unwrap_or_default()
    } else if mode != CaptureMode::Inherit {
        let log = captured_log.lock().unwrap().clone();

        if mode == CaptureMode::Buffer {
             if let Some(stdout_buf) = captured_stdout {
                 let s = stdout_buf.lock().unwrap();
                 if !s.trim().is_empty() {
                     println!("[{}] {}", task_label.cyan(), s.trim());
                 }
             }
             if let Some(stderr_buf) = captured_stderr {
                 let s = stderr_buf.lock().unwrap();
                 if !s.trim().is_empty() {
                     eprintln!("[{}] {}", task_label.red(), s.trim());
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

pub fn detect_shell(config_shell: Option<&str>) -> String {
    if let Some(shell) = config_shell {
        return shell.to_string();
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
    fn test_positional_does_not_rewrite_single_quoted_shell_syntax() {
        let expanded = expand_positional_args("awk '{print $1}'", &["f.txt".to_string()]);
        assert_eq!(expanded, "awk '{print $1}' f.txt");
    }

    #[test]
    fn test_positional_matches_multi_digit_indices_greedily() {
        let args: Vec<String> = (1..=10).map(|index| format!("arg{}", index)).collect();
        let expanded = expand_positional_args("echo $10", &args);
        assert_eq!(expanded, "echo arg10");
    }

    #[test]
    fn test_positional_splat_inside_single_quotes_is_not_expanded() {
        let expanded = expand_positional_args("echo '$@'", &["arg one".to_string()]);
        assert_eq!(expanded, "echo '$@' 'arg one'");
    }

    #[test]
    fn test_positional_inside_double_quotes_keeps_one_word() {
        let expanded = expand_positional_args(r#"echo "$1""#, &["a b".to_string()]);
        assert_eq!(expanded, r#"echo "a b""#);
        let words = shell_words::split(&expanded).unwrap();
        assert_eq!(words, vec!["echo", "a b"]);
    }

    #[test]
    fn test_positional_outside_quotes_is_shell_quoted() {
        let expanded = expand_positional_args("echo $1", &["a b".to_string()]);
        assert_eq!(expanded, "echo 'a b'");
        let words = shell_words::split(&expanded).unwrap();
        assert_eq!(words, vec!["echo", "a b"]);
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
