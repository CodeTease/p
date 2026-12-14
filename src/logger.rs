use anyhow::{Context, Result};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use chrono::Local;
use regex::Regex;
use crate::config::{PavidiConfig, LogStrategy, active_settings};
use crate::paths::{ensure_p_dir, LOGS_DIR};
use std::sync::LazyLock;
use std::time::Duration;
use blake3::Hasher;

static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap());

fn is_sensitive_key(key: &str) -> bool {
    let key = key.to_uppercase();
    key.contains("KEY") || key.contains("TOKEN") || key.contains("PASS") || key.contains("SECRET")
}

/// Applies custom secret patterns and sensitive `KEY=value` assignments to
/// console output before it reaches the terminal or CI log.
#[derive(Clone)]
pub struct Redactor {
    patterns: Vec<Regex>,
    assignments: Vec<Regex>,
    sensitive_values: Vec<String>,
}

impl Redactor {
    pub fn from_config(config: &PavidiConfig) -> Self {
        let patterns = active_settings(config)
            .map(|settings| settings.compiled_secret_patterns.clone())
            .unwrap_or_default();

        let assignments = config
            .env
            .keys()
            .filter(|key| is_sensitive_key(key))
            .filter_map(|key| {
                Regex::new(&format!(
                    r"(?m)(\b{}\b\s*=\s*)[^\r\n]*",
                    regex::escape(key)
                ))
                .ok()
            })
            .collect();

        // Values of sensitive keys may appear in output without their `KEY=`
        // prefix (for example `echo $API_KEY`).
        let mut sensitive_values: Vec<String> = config
            .env
            .iter()
            .filter(|(key, value)| is_sensitive_key(key) && !value.is_empty())
            .map(|(_, value)| value.clone())
            .collect();
        sensitive_values.sort_by_key(|value| std::cmp::Reverse(value.len()));

        Self {
            patterns,
            assignments,
            sensitive_values,
        }
    }

    pub fn has_redactions(&self) -> bool {
        !self.patterns.is_empty()
            || !self.assignments.is_empty()
            || !self.sensitive_values.is_empty()
    }

    pub fn redact(&self, content: &str) -> String {
        let mut redacted = content.to_string();

        for assignment in &self.assignments {
            redacted = assignment
                .replace_all(&redacted, "${1}[REDACTED]")
                .to_string();
        }

        for value in &self.sensitive_values {
            redacted = redacted.replace(value, "[REDACTED]");
        }

        for pattern in &self.patterns {
            redacted = pattern.replace_all(&redacted, "[REDACTED]").to_string();
        }

        redacted
    }

    pub fn redact_env_value(&self, key: &str, value: &str) -> String {
        if is_sensitive_key(key) {
            "[REDACTED]".to_string()
        } else {
            self.redact(value)
        }
    }
}

pub fn strip_ansi(content: &str) -> String {
    ANSI_RE.replace_all(content, "").to_string()
}

pub fn write_log(
    task_name: &str,
    cmd_str: &str,
    content: &str,
    config: &PavidiConfig,
    duration: Duration,
    exit_code: i32,
    env_vars: &HashMap<String, String>
) -> Result<Option<PathBuf>> {
    // 1. Determine Strategy
    let (strategy, log_plain) = active_settings(config)
        .map(|settings| (settings.log_strategy, settings.log_plain.unwrap_or(true)))
        .unwrap_or((None, true));

    let strategy = strategy.unwrap_or(LogStrategy::None);

    match strategy {
        LogStrategy::None => return Ok(None),
        LogStrategy::ErrorOnly => {
            if exit_code == 0 {
                return Ok(None);
            }
        },
        LogStrategy::Always => {},
    }

    // 2. Generate Path
    let now = Local::now();
    let date_str = now.format("%Y-%m-%d").to_string();
    let time_str = now.format("%H%M%S").to_string();
    let nanos = now.timestamp_nanos_opt().unwrap_or_default();
    let safe_task_name = task_name.replace(
        |character: char| !character.is_ascii_alphanumeric() && character != '-' && character != '_',
        "_",
    );

    // Short hash: command content and nanosecond time distinguish multiple
    // commands from the same task in the same second.
    let mut hasher = Hasher::new();
    hasher.update(task_name.as_bytes());
    hasher.update(cmd_str.as_bytes());
    hasher.update(exit_code.to_string().as_bytes());
    hasher.update(&nanos.to_le_bytes());
    let hash_full = hasher.finalize().to_hex().to_string();
    let short_hash = &hash_full[0..6];

    ensure_p_dir()?;
    let log_dir = Path::new(LOGS_DIR)
        .join(date_str)
        .join(exit_code.to_string());

    fs::create_dir_all(&log_dir).context("Failed to create log directory")?;

    // 3. Format Content
    let mut file_content = String::new();
    
    // Header
    file_content.push_str("=== PAVIDI EXECUTION LOG ===\n");
    file_content.push_str(&format!("Task: {}\n", task_name));
    file_content.push_str(&format!("Command: {}\n", cmd_str));
    file_content.push_str(&format!("Time: {}\n", now.to_rfc3339()));
    file_content.push_str("=== ENVIRONMENT SNAPSHOT ===\n");
    
    // Filter sensitive envs
    let mut sorted_keys: Vec<_> = env_vars.keys().collect();
    sorted_keys.sort();
    
    for k in sorted_keys {
        let v = &env_vars[k];
        let k_upper = k.to_uppercase();
        if k_upper.contains("KEY") || k_upper.contains("TOKEN") || k_upper.contains("PASS") || k_upper.contains("SECRET") {
             file_content.push_str(&format!("{} = [REDACTED]\n", k));
        } else {
             file_content.push_str(&format!("{} = {}\n", k, v));
        }
    }
    file_content.push_str("============================\n\n");

    // Body
    let body = if log_plain {
        strip_ansi(content)
    } else {
        content.to_string()
    };
    file_content.push_str(&body);
    if !body.ends_with('\n') {
        file_content.push('\n');
    }

    // Footer
    file_content.push_str("\n============================\n");
    file_content.push_str(&format!("Exit Code: {}\n", exit_code));
    file_content.push_str(&format!("Duration: {} ms\n", duration.as_millis()));
    file_content.push_str(&format!("End Time: {}\n", Local::now().to_rfc3339()));
    file_content.push_str("============================\n");

    // Apply Custom Secret Masking
    let secret_patterns = active_settings(config)
        .map(|settings| settings.compiled_secret_patterns.as_slice())
        .unwrap_or(&[]);

    for pattern in secret_patterns {
        file_content = pattern.replace_all(&file_content, "[REDACTED]").to_string();
    }

    // create_new guarantees uniqueness even if the hash inputs collide; retry
    // with a numeric suffix instead of truncating an existing log.
    let mut attempt = 0;
    let log_path = loop {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("_{}", attempt)
        };
        let filename = format!(
            "{}_{}_{}{}.log",
            time_str, safe_task_name, short_hash, suffix
        );
        let candidate = log_dir.join(filename);

        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(file_content.as_bytes())
                    .context("Failed to write log file")?;
                break candidate;
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                attempt += 1;
                if attempt > 1000 {
                    return Err(error).context("Failed to find a unique log file name");
                }
            }
            Err(error) => return Err(error).context("Failed to write log file"),
        }
    };

    Ok(Some(log_path))
}
