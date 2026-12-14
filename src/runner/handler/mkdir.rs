// Mkdir portable handler

use anyhow::{Result, Context, bail};
use std::fs;

pub fn handle_mkdir(args: &[String]) -> Result<()> {
    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for arg in args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                // Parents are always created, so -p is an accepted no-op.
                "-p" | "--parents" => {}
                other => bail!("mkdir: unsupported flag '{}'", other),
            }
        } else {
            paths.push(arg.clone());
        }
    }

    for path in paths {
        // mkdir is documented as always behaving like `mkdir -p`.
        fs::create_dir_all(&path)
            .with_context(|| format!("Failed to create directory: {}", path))?;
    }
    Ok(())
}
