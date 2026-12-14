use anyhow::{Result, Context};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use colored::*;
use crate::paths::{ensure_p_dir, CACHE_DIR};

pub fn ensure_cache_setup() -> Result<()> {
    ensure_p_dir()?;
    fs::create_dir_all(Path::new(CACHE_DIR)).context("Failed to create cache directory")?;
    Ok(())
}

fn get_cache_path(task_name: &str) -> PathBuf {
    // Sanitize task name for filename
    let safe_name = task_name.replace(|c: char| !c.is_alphanumeric() && c != '-' && c != '_', "_");
    Path::new(CACHE_DIR).join(format!("{}.hash", safe_name))
}

/// Version prefix for the cache key. Bump when the hashed inputs change so
/// old cache entries are treated as misses instead of being misread.
const CACHE_FORMAT_VERSION: &[u8] = b"pavidi-cache-v2\0";

pub fn compute_hash(
    sources: &[String],
    env: &HashMap<String, String>,
    commands: &[String],
    extra_args: &[String],
) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CACHE_FORMAT_VERSION);
    let mut file_paths = Vec::new();

    for pattern in sources {
        for entry in glob::glob(pattern)? {
            match entry {
                Ok(path) => {
                    if path.is_file() {
                        file_paths.push(path);
                    }
                },
                Err(e) => return Err(anyhow::anyhow!("Glob error: {}", e)),
            }
        }
    }

    // Sort to ensure consistent hash regardless of glob order or filesystem order
    file_paths.sort();

    for path in file_paths {
        // Hash the path itself (so renaming a file changes hash)
        hasher.update(path.to_string_lossy().as_bytes());
        
        let mut file = fs::File::open(&path)?;
        let mut buffer = [0; 4096];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 { break; }
            hasher.update(&buffer[..n]);
        }
    }

    // Hash environment variables
    let mut env_keys: Vec<_> = env.keys().collect();
    env_keys.sort();

    for key in env_keys {
        if let Some(val) = env.get(key) {
            hasher.update(key.as_bytes());
            hasher.update(b"=");
            hasher.update(val.as_bytes());
            hasher.update(b"\n");
        }
    }

    // The command text and the arguments passed to the task are inputs too.
    // Without them, editing only `cmds` (or passing different `$1` values)
    // would still hit the previous cache entry.
    for command in commands {
        hasher.update(command.as_bytes());
        hasher.update(b"\0");
    }
    for arg in extra_args {
        hasher.update(arg.as_bytes());
        hasher.update(b"\0");
    }

    Ok(hasher.finalize().to_hex().to_string())
}

pub fn is_up_to_date(
    task_name: &str,
    sources: &[String],
    outputs: &[String],
    env: &HashMap<String, String>,
    commands: &[String],
    extra_args: &[String],
    trace: bool,
) -> Result<bool> {
    // This check must stay read-only. In particular it must not create .p/
    // just because a task declares sources and outputs.
    if !Path::new(CACHE_DIR).exists() {
        if trace {
            eprintln!("{} [TRACE] Cache miss for '{}': No cache directory.", "🔍".blue(), task_name);
        }
        return Ok(false);
    }

    // 1. Check if all outputs exist
    for pattern in outputs {
        let mut found_any = false;
        let paths = glob::glob(pattern).context("Failed to glob output")?;
        
        for entry in paths {
            match entry {
                Ok(path) => {
                     // Check if it exists (it should, glob returns existing files)
                     if path.exists() {
                         found_any = true;
                     }
                },
                Err(_) => {} // skip error?
            }
        }
        
        // If a pattern in 'outputs' yields NO files, we consider outputs missing.
        // e.g. outputs=["dist/bundle.js"]. If file missing, glob is empty. found_any=false.
        if !found_any {
             if trace {
                 eprintln!("{} [TRACE] Cache miss for '{}': Output pattern '{}' matched no files.", "🔍".blue(), task_name, pattern);
             }
             return Ok(false);
        }
    }

    // 2. Check Hash
    let current_hash = compute_hash(sources, env, commands, extra_args)?;
    let cache_path = get_cache_path(task_name);
    
    if !cache_path.exists() {
        if trace {
            eprintln!("{} [TRACE] Cache miss for '{}': No previous cache found.", "🔍".blue(), task_name);
        }
        return Ok(false);
    }

    let cached_hash = fs::read_to_string(cache_path)?;
    
    if current_hash.trim() != cached_hash.trim() {
        if trace {
            eprintln!("{} [TRACE] Cache miss for '{}': Hash mismatch (sources or env changed).", "🔍".blue(), task_name);
            // Optional: Print hash diff if really needed, but mismatch reason is usually enough
            eprintln!("       Current: {}", current_hash.trim());
            eprintln!("       Cached:  {}", cached_hash.trim());
        }
        return Ok(false);
    }
    
    Ok(true)
}

pub fn save_cache(
    task_name: &str,
    sources: &[String],
    env: &HashMap<String, String>,
    commands: &[String],
    extra_args: &[String],
) -> Result<()> {
    ensure_cache_setup()?;
    let current_hash = compute_hash(sources, env, commands, extra_args)?;
    let cache_path = get_cache_path(task_name);
    fs::write(cache_path, current_hash)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_does_not_depend_on_environment_insertion_order() {
        let mut first = HashMap::new();
        first.insert("B".to_string(), "2".to_string());
        first.insert("A".to_string(), "1".to_string());

        let mut second = HashMap::new();
        second.insert("A".to_string(), "1".to_string());
        second.insert("B".to_string(), "2".to_string());

        assert_eq!(
            compute_hash(&[], &first, &[], &[]).unwrap(),
            compute_hash(&[], &second, &[], &[]).unwrap()
        );
    }

    #[test]
    fn hash_changes_with_commands_and_arguments() {
        let env = HashMap::new();
        let base = compute_hash(&[], &env, &["echo one".to_string()], &[]).unwrap();
        let changed_command = compute_hash(&[], &env, &["echo two".to_string()], &[]).unwrap();
        let changed_args =
            compute_hash(&[], &env, &["echo one".to_string()], &["arg".to_string()]).unwrap();

        assert_ne!(base, changed_command);
        assert_ne!(base, changed_args);
    }
}
