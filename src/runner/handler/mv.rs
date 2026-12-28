// Mv portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use crate::runner::common::expand_globs;
use crate::utils::PortableToken;
use crate::runner::common::resolve_targets;

pub fn handle_mv(args: &[PortableToken]) -> Result<()> {
    let expanded_args = expand_globs(args);

    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for arg in &expanded_args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            bail!("mv: unsupported flag '{}'", arg);
        }

        paths.push(arg.clone());
    }

    if paths.len() < 2 {
        bail!("mv command requires at least source and destination");
    }

    for (source, target) in resolve_targets(&paths)? {
        fs::rename(&source, &target).with_context(|| {
            format!(
                "Failed to move from {} to {}",
                source.display(),
                target.display()
            )
        })?;
    }

    Ok(())
}
