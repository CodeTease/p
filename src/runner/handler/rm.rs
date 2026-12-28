// Rm portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use std::path::Path;
use crate::runner::common::entry_exists;
use crate::runner::common::expand_globs;
use crate::utils::PortableToken;

pub fn handle_rm(args: &[PortableToken]) -> Result<()> {
    let args = expand_globs(args);

    let mut recursive = false;
    let mut force = false;
    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for arg in &args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-r" | "-R" | "--recursive" => recursive = true,
                "-f" | "--force" => force = true,
                combined if combined.starts_with('-') && !combined.starts_with("--") => {
                    let flags = &combined[1..];
                    if flags.is_empty()
                        || !flags.chars().all(|flag| matches!(flag, 'r' | 'R' | 'f'))
                    {
                        bail!("rm: unsupported flag '{}'", combined);
                    }
                    recursive |= flags.contains(['r', 'R']);
                    force |= flags.contains('f');
                }
                other => bail!("rm: unsupported flag '{}'", other),
            }
        } else {
            paths.push(arg);
        }
    }

    for path in paths {
        let p = Path::new(path);
        if !entry_exists(p) {
            if !force {
                bail!("File not found: {}", path);
            }
            continue;
        }

        if p.is_dir() {
            if recursive {
                fs::remove_dir_all(p).with_context(|| format!("Failed to remove directory: {}", path))?;
            } else {
                bail!("Cannot remove directory '{}' without -r", path);
            }
        } else {
            fs::remove_file(p).with_context(|| format!("Failed to remove file: {}", path))?;
        }
    }
    Ok(())
}
