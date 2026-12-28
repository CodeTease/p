// Mkdir portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use crate::utils::PortableToken;

pub fn handle_mkdir(args: &[PortableToken]) -> Result<()> {
    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for token in args {
        let arg = token.value.as_str();
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            match arg {
                // Parents are always created, so -p is an accepted no-op.
                "-p" | "--parents" => {}
                other => bail!("mkdir: unsupported flag '{}'", other),
            }
        } else {
            paths.push(arg.to_string());
        }
    }

    for path in paths {
        // mkdir is documented as always behaving like `mkdir -p`.
        fs::create_dir_all(&path)
            .with_context(|| format!("Failed to create directory: {}", path))?;
    }
    Ok(())
}
