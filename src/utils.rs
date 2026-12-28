use anyhow::{Context, Result, bail};
use colored::*;
use std::collections::HashMap;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::env;
#[cfg(not(unix))]
use wait_timeout::ChildExt;
use std::time::{Duration, Instant};
use std::io::{BufReader, BufRead, Read};
use regex::Regex;
use std::thread;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::mpsc;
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




/// One character-class run of a portable command token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    /// True when the run must keep its literal meaning: it was quoted,
    /// backslash-escaped, or substituted from data. Such text never takes
    /// part in glob expansion.
    pub data: bool,
}

/// One word of a portable command, split with shell-word rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableToken {
    pub value: String,
    pub segs: Vec<Seg>,
}

impl PortableToken {
    /// Text that was written unquoted in the command itself.
    pub fn raw_text(&self) -> String {
        self.segs
            .iter()
            .filter(|seg| !seg.data)
            .map(|seg| seg.text.as_str())
            .collect()
    }
}

enum ScanState {
    Delimiter,
    Backslash,
    Unquoted,
    UnquotedBackslash,
    SingleQuoted,
    DoubleQuoted,
    DoubleQuotedBackslash,
    Comment,
}

/// Split like `shell_words::split`, but keep the quoting provenance of every
/// character so data values can be told apart from unquoted patterns.
pub fn scan_portable_tokens(s: &str) -> Result<Vec<PortableToken>, shell_words::ParseError> {
    use ScanState::*;

    let mut tokens: Vec<PortableToken> = Vec::new();
    let mut value = String::new();
    let mut segs: Vec<Seg> = Vec::new();
    let mut state = Delimiter;

    let flush = |tokens: &mut Vec<PortableToken>, value: &mut String, segs: &mut Vec<Seg>| {
        tokens.push(PortableToken { value: std::mem::take(value), segs: std::mem::take(segs) });
    };
    let push_seg = |segs: &mut Vec<Seg>, text: &str, data: bool| {
        if text.is_empty() {
            return;
        }
        match segs.last_mut() {
            Some(last) if last.data == data => last.text.push_str(text),
            _ => segs.push(Seg { text: text.to_string(), data }),
        }
    };

    let mut chars = s.chars();

    loop {
        let c = chars.next();
        state = match state {
            Delimiter => match c {
                None => break,
                Some('\'') => SingleQuoted,
                Some('"') => DoubleQuoted,
                Some('\\') => Backslash,
                Some('\t') | Some(' ') | Some('\n') => Delimiter,
                Some('#') => Comment,
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), false);
                    Unquoted
                }
            },
            Backslash => match c {
                None => {
                    value.push('\\');
                    push_seg(&mut segs, "\\", true);
                    flush(&mut tokens, &mut value, &mut segs);
                    break;
                }
                Some('\n') => Delimiter,
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), true);
                    Unquoted
                }
            },
            Unquoted => match c {
                None => {
                    flush(&mut tokens, &mut value, &mut segs);
                    break;
                }
                Some('\'') => SingleQuoted,
                Some('"') => DoubleQuoted,
                Some('\\') => UnquotedBackslash,
                Some('\t') | Some(' ') | Some('\n') => {
                    flush(&mut tokens, &mut value, &mut segs);
                    Delimiter
                }
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), false);
                    Unquoted
                }
            },
            UnquotedBackslash => match c {
                None => {
                    value.push('\\');
                    push_seg(&mut segs, "\\", true);
                    flush(&mut tokens, &mut value, &mut segs);
                    break;
                }
                Some('\n') => Unquoted,
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), true);
                    Unquoted
                }
            },
            SingleQuoted => match c {
                None => return Err(shell_words::ParseError),
                Some('\'') => Unquoted,
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), true);
                    SingleQuoted
                }
            },
            DoubleQuoted => match c {
                None => return Err(shell_words::ParseError),
                Some('"') => Unquoted,
                Some('\\') => DoubleQuotedBackslash,
                Some(c) => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), true);
                    DoubleQuoted
                }
            },
            DoubleQuotedBackslash => match c {
                None => return Err(shell_words::ParseError),
                Some('\n') => DoubleQuoted,
                Some(c @ '$') | Some(c @ '`') | Some(c @ '"') | Some(c @ '\\') => {
                    value.push(c);
                    push_seg(&mut segs, &c.to_string(), true);
                    DoubleQuoted
                }
                Some(c) => {
                    value.push('\\');
                    value.push(c);
                    push_seg(&mut segs, &format!("\\{c}"), true);
                    DoubleQuoted
                }
            },
            Comment => match c {
                None => break,
                Some('\n') => Delimiter,
                Some(_) => Comment,
            },
        }
    }

    Ok(tokens)
}

/// Prepare a portable command for dispatch: expand positional arguments,
/// split with shell-word rules, then interpolate environment placeholders per
/// token without re-splitting. Keeps each token's quoting provenance so data
/// values can be told apart from unquoted patterns.
/// provenance so data values can be told apart from unquoted patterns.
pub fn expand_portable_tokens(
    cmd_str: &str,
    args: &[String],
    env_vars: &HashMap<String, String>,
) -> Result<Vec<PortableToken>> {
    let expanded = expand_positional_args(cmd_str, args);
    let tokens =
        scan_portable_tokens(&expanded).context("Failed to parse portable command arguments")?;
    Ok(tag_env_tokens(tokens, env_vars))
}

/// Replace `${VAR}`/`$VAR` inside each token's segments, marking every
/// substituted value as data so it can never be glob-expanded.
fn tag_env_tokens(
    tokens: Vec<PortableToken>,
    env_vars: &HashMap<String, String>,
) -> Vec<PortableToken> {
    tokens
        .into_iter()
        .map(|mut token| {
            let mut segs = Vec::new();
            for seg in std::mem::take(&mut token.segs) {
                segs.extend(tag_env_seg(&seg, env_vars));
            }
            token.segs = merge_segs(segs);
            token.value = token.segs.iter().map(|seg| seg.text.as_str()).collect();
            token
        })
        .collect()
}

fn tag_env_seg(seg: &Seg, env_vars: &HashMap<String, String>) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut last = 0;
    for caps in ENV_RE.captures_iter(&seg.text) {
        let range = caps.get(0).unwrap().range();
        if range.start > last {
            out.push(Seg {
                text: seg.text[last..range.start].to_string(),
                data: seg.data,
            });
        }
        let key = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        match env_vars.get(key) {
            Some(val) => out.push(Seg {
                text: val.to_string(),
                data: true,
            }),
            None => out.push(Seg {
                text: caps.get(0).unwrap().as_str().to_string(),
                data: seg.data,
            }),
        }
        last = range.end;
    }
    if last < seg.text.len() {
        out.push(Seg {
            text: seg.text[last..].to_string(),
            data: seg.data,
        });
    }
    if out.is_empty() {
        out.push(seg.clone());
    }
    out
}

fn merge_segs(segs: Vec<Seg>) -> Vec<Seg> {
    let mut merged: Vec<Seg> = Vec::new();
    for seg in segs {
        match merged.last_mut() {
            Some(last) if last.data == seg.data => last.text.push_str(&seg.text),
            _ => merged.push(seg),
        }
    }
    merged
}

/// Read one child stream, redact it, optionally tee it to the terminal, and
/// accumulate it for logging and buffer-mode reporting. Sends `()` on `done`
/// once the stream reaches EOF so callers can bound how long they wait.
fn pump<R: Read + Send + 'static>(
    reader: R,
    is_stderr: bool,
    mode: CaptureMode,
    log: Arc<Mutex<String>>,
    buffer: Option<Arc<Mutex<String>>>,
    redactor: Option<Redactor>,
    done: mpsc::Sender<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut chunk: Vec<u8> = Vec::new();
        loop {
            chunk.clear();
            match reader.read_until(b'\n', &mut chunk) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
            let mut line = String::from_utf8_lossy(&chunk).into_owned();
            if line.ends_with('\n') {
                line.pop();
                if line.ends_with('\r') {
                    line.pop();
                }
            }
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
        let _ = done.send(());
    })
}

/// Wait for `count` pump threads to signal EOF on their stream. With a grace
/// period each wait is bounded so a descendant that never closes its pipe end
/// cannot hang the caller; returns whether every signal arrived.
fn drain_readers(done_rx: &mpsc::Receiver<()>, count: usize, grace: Option<Duration>) -> bool {
    let grace_deadline = grace.map(|g| Instant::now() + g);
    let mut all_signalled = true;
    for _ in 0..count {
        let ok = match grace_deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                done_rx.recv_timeout(remaining).is_ok()
            }
            None => {
                let _ = done_rx.recv();
                true
            }
        };
        if !ok {
            all_signalled = false;
        }
    }
    all_signalled
}

#[cfg(unix)]
/// Poll whether the child exited without reaping it. Ok(true) is an unreaped
/// zombie (WNOWAIT), Ok(false) still running; Err carries errno so callers can
/// retry EINTR and treat any other failure (for example ECHILD when children
/// are auto-reaped) as unusable zombie tracking instead of "still running".
fn child_exited_unreaped(child_id: u32) -> Result<bool, i32> {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            child_id as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
        )
    };
    if rc == 0 {
        unsafe { Ok(info.si_pid() as i32 == child_id as i32) }
    } else {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
    }
}

#[cfg(unix)]
fn reap_raw_status(child_id: u32) -> i32 {
    let mut status = 0;
    unsafe {
        libc::waitpid(child_id as i32, &mut status, 0);
    }
    status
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
    let (done_tx, done_rx) = mpsc::channel::<()>();

    if mode != CaptureMode::Inherit {
        if let Some(stdout) = child.stdout.take() {
            let tx = done_tx.clone();
            threads.push(pump(
                stdout,
                false,
                mode,
                captured_log.clone(),
                captured_stdout.clone(),
                redactor.cloned(),
                tx,
            ));
        }

        if let Some(stderr) = child.stderr.take() {
            let tx = done_tx.clone();
            threads.push(pump(
                stderr,
                true,
                mode,
                captured_log.clone(),
                captured_stderr.clone(),
                redactor.cloned(),
                tx,
            ));
        }
    }
    drop(done_tx);

    // The task timeout covers the whole command: waiting for the shell, and
    // draining its output. A background descendant may keep a pipe write end
    // open after the shell exited, so the drain must respect the deadline too;
    // an unbounded join would hang p until that descendant exits on its own.
    let budget = timeout;
    let started = Instant::now();
    let deadline = budget.map(|t| started + t);

    let kill_group = |child: &mut Child| {
        #[cfg(unix)]
        {
            // Negative pid targets the whole process group.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
        }
        let _ = child.kill();
    };

    let status: ExitStatus;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        // Wait for the shell to exit WITHOUT reaping it first (WNOWAIT keeps
        // it a zombie), so its pid cannot be recycled until we reap, and a
        // group kill at any point before the reap cannot hit an unrelated
        // process group.
        let poll = Duration::from_millis(5);
        let wait_started = Instant::now();
        let mut deadline_hit = false;
        let mut waitid_broken = false;
        loop {
            match child_exited_unreaped(child.id()) {
                Ok(true) => break,
                Ok(false) => {}
                Err(errno) if errno == libc::EINTR => {
                    thread::sleep(poll);
                    continue;
                }
                Err(_) => {
                    // Zombie tracking is unusable (for example ECHILD when
                    // children are auto-reaped): never group-kill on recycled
                    // pids later, fall back to plain reaping waits below.
                    waitid_broken = true;
                    break;
                }
            }
            let deadline_passed = budget.is_some_and(|t| wait_started.elapsed() >= t);
            if deadline_passed {
                deadline_hit = true;
                break;
            }
            thread::sleep(poll);
        }

        // Fallback when zombie tracking is unusable: poll waitpid (which reaps
        // on exit) and disable every group kill, since the pid may already be
        // recycled once reaped or auto-reaped.
        let mut fallback_raw: Option<i32> = None;
        let mut reaped_by_fallback = false;
        let mut fallback_errno: Option<i32> = None;
        let mut auto_reaped = false;
        if waitid_broken {
            let mut fb_deadline = false;
            loop {
                let mut st = 0;
                let r = unsafe { libc::waitpid(child.id() as i32, &mut st, libc::WNOHANG) };
                if r == child.id() as i32 {
                    fallback_raw = Some(st);
                    reaped_by_fallback = true;
                    break;
                }
                if r < 0 {
                    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    if errno == libc::EINTR {
                        thread::sleep(poll);
                        continue;
                    }
                    fallback_errno = Some(errno);
                    if errno == libc::ECHILD {
                        auto_reaped = true;
                    }
                    break;
                }
                let deadline_passed = budget.is_some_and(|t| wait_started.elapsed() >= t);
                if deadline_passed {
                    fb_deadline = true;
                    break;
                }
                thread::sleep(poll);
            }
            if fb_deadline {
                // The fallback waitpid just observed the child still running
                // (it returned 0), so its pid cannot be recycled yet: kill the
                // whole group so spawned descendants close the pipes instead
                // of leaving the reader threads blocked after the timeout.
                kill_group(&mut child);
                let _ = child.wait();
                drain_readers(&done_rx, threads.len(), Some(Duration::from_millis(1000)));
                let t = budget.expect("fallback deadline only runs with a timeout");
                bail!("Execution timed out after {:?}", t);
            }
        }

        let group_kill_safe = !waitid_broken && !reaped_by_fallback && !auto_reaped;
        if deadline_hit {
            // The shell never exited inside the task timeout; it is still
            // running or exiting unreaped, so the pid is not recycled yet.
            if group_kill_safe {
                kill_group(&mut child);
            } else {
                let _ = child.kill();
            }
            let _ = child.wait();

            // With the group terminated the readers reach EOF; wait a short
            // grace so no thread keeps writing to the terminal after the task
            // reports a timeout, but never hang on a descendant that escaped
            // the group.
            drain_readers(&done_rx, threads.len(), Some(Duration::from_millis(1000)));
            let t = budget.expect("deadline branch only runs with a timeout");
            bail!("Execution timed out after {:?}", t);
        }

        // Wait for readers to finish. Without a deadline this waits as long as
        // the streams stay open; with one it stops at the task timeout and
        // reports a timeout instead of hanging.
        if !threads.is_empty() {
            match deadline {
                Some(deadline) => {
                    let mut timed_out = false;
                    let mut received = 0;
                    for _ in 0..threads.len() {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        match done_rx.recv_timeout(remaining) {
                            Ok(()) => received += 1,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                timed_out = true;
                                break;
                            }
                            // Every pump dropped its sender without signalling
                            // (for example a panicked reader): the streams are
                            // closed, which is not a timeout.
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    if timed_out {
                        // Readers still hold the pipes past the task timeout: a
                        // descendant kept a write end open after the shell
                        // exited. The shell is still an unreaped zombie, so
                        // the pid is not recycled: terminate the group (which
                        // closes the descendant-held write ends) instead of
                        // leaking the blocked readers, then reap before
                        // reporting the timeout. In the fallback the child may
                        // already be reaped or auto-reaped, so the pid can be
                        // recycled: skip the group kill and reap there.
                        let pid_unreaped = !waitid_broken && !reaped_by_fallback && !auto_reaped;
                        if pid_unreaped {
                            kill_group(&mut child);
                        }
                        drain_readers(&done_rx, threads.len() - received, Some(Duration::from_millis(1000)));
                        if pid_unreaped {
                            reap_raw_status(child.id());
                        }
                        let t = budget.expect("bounded drain only runs with a timeout");
                        bail!("Execution timed out after {:?}", t);
                    }
                }
                None => {
                    drain_readers(&done_rx, threads.len(), None);
                }
            }
            for t in threads {
                let _ = t.join();
            }
        }

        if waitid_broken && !reaped_by_fallback {
            // The child was reaped somewhere else; plain wait reports it only
            // while it is still ours (a non-ECHILD failure). When children are
            // auto-reaped there is no status for plain wait to report.
            if fallback_errno == Some(libc::ECHILD) {
                bail!(
                    "Exit status unavailable: child processes are auto-reaped in this environment (SIGCHLD ignored or SA_NOCLDWAIT); cannot wait for the task command"
                );
            }
            status = child.wait().context("Failed to wait on child")?;
        } else {
            let raw = if reaped_by_fallback {
                fallback_raw.expect("fallback reap always carries a status")
            } else {
                reap_raw_status(child.id())
            };
            status = <ExitStatus as ExitStatusExt>::from_raw(raw);
        }
    }
    #[cfg(not(unix))]
    {
        status = match budget {
            Some(t) => {
                match child.wait_timeout(t).context("Failed to wait on child")? {
                    Some(status) => status,
                    None => {
                        let _ = child.kill();
                        child.wait().context("Failed to wait on killed child")?;
                        drain_readers(&done_rx, threads.len(), Some(Duration::from_millis(1000)));
                        bail!("Execution timed out after {:?}", t);
                    }
                }
            },
            None => child.wait().context("Failed to wait on child")?,
        };
        if !threads.is_empty() {
            match deadline {
                Some(deadline) => {
                    let mut timed_out = false;
                    let mut received = 0;
                    for _ in 0..threads.len() {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        match done_rx.recv_timeout(remaining) {
                            Ok(()) => received += 1,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                timed_out = true;
                                break;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    if timed_out {
                        drain_readers(&done_rx, threads.len() - received, Some(Duration::from_millis(1000)));
                        let t = budget.expect("bounded drain only runs with a timeout");
                        bail!("Execution timed out after {:?}", t);
                    }
                }
                None => {
                    drain_readers(&done_rx, threads.len(), None);
                }
            }
            for t in threads {
                let _ = t.join();
            }
        }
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
    fn scanner_splits_like_shell_words() {
        let samples = [
            r#""#,
            "a b",
            "'' x",
            "a  b",
            "  ",
            r#"'a'''b'"#,
            r#""a\qb""#,
            "a\
b",
            "#comment only",
            "cmd #comment",
            "a#b c",
            r#"x\ y"#,
            "'quoted arg' plain",
            r#""double "quoted" arg""#,
            r#"trailing\"#,
            "unclosed'",
            r#"unclosed""#,
            r#"a'b"#,
        ];
        for sample in samples {
            let scanned = scan_portable_tokens(sample)
                .map(|tokens| tokens.into_iter().map(|token| token.value).collect::<Vec<_>>());
            let words = shell_words::split(sample);
            assert_eq!(scanned.is_err(), words.is_err(), "sample {sample:?}");
            if let (Ok(scanned), Ok(words)) = (&scanned, &words) {
                assert_eq!(scanned, words, "sample {sample:?}");
            }
        }
    }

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

        let tokens = expand_portable_tokens("p:cat $MY_VAR", &[], &env).unwrap();
        let expanded: Vec<String> = tokens.iter().map(|token| token.value.clone()).collect();
        assert_eq!(expanded, vec!["p:cat", "value with spaces"]);
    }

    #[test]
    fn test_portable_positional_and_env_interpolation() {
        let mut env = HashMap::new();
        env.insert("MY_VAR".to_string(), "value".to_string());

        let args = vec!["arg1".to_string()];
        let tokens = expand_portable_tokens("p:cat $1 $MY_VAR", &args, &env).unwrap();
        let expanded: Vec<String> = tokens.iter().map(|token| token.value.clone()).collect();
        assert_eq!(expanded, vec!["p:cat", "arg1", "value"]);
    }
}
