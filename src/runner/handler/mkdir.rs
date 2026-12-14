// Mkdir portable handler

use anyhow::{Result, Context, bail};
use std::fs;

pub fn handle_mkdir(args: &[String]) -> Result<()> {
    let mut parents = false;
    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for arg in args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-p" | "--parents" => parents = true,
                other => bail!("mkdir: unsupported flag '{}'", other),
            }
        } else {
            paths.push(arg.clone());
        }
    }

    for path in paths {
        if parents {
            fs::create_dir_all(&path)
                .with_context(|| format!("Failed to create directory (with parents): {}", path))?;
        } else {
            fs::create_dir(&path)
                .with_context(|| format!("Failed to create directory: {}", path))?;
        }
    }
    Ok(())
}
