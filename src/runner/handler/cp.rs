// Cp portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use crate::runner::common::copy_dir_recursive;
use crate::runner::common::ensure_destination_outside_source;
use crate::runner::common::expand_globs;
use crate::utils::PortableToken;
use crate::runner::common::resolve_targets;

pub fn handle_cp(args: &[PortableToken]) -> Result<()> {
    let expanded_args = expand_globs(args);

    let mut recursive = false;
    let mut paths = Vec::new();
    let mut parsing_flags = true;

    for arg in &expanded_args {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            match arg.as_str() {
                "-r" | "-R" | "--recursive" => recursive = true,
                other => bail!("cp: unsupported flag '{}'", other),
            }
        } else {
            paths.push(arg.clone());
        }
    }

    if paths.len() < 2 {
        bail!("cp requires at least source and destination");
    }

    for (source, target) in resolve_targets(&paths)? {
        if source.is_dir() {
            if recursive {
                ensure_destination_outside_source(&source, &target)?;
                copy_dir_recursive(&source, &target)?;
            } else {
                bail!(
                    "Omitting directory '{}' (use -r to copy)",
                    source.display()
                );
            }
        } else {
            ensure_destination_outside_source(&source, &target)?;
            fs::copy(&source, &target).with_context(|| {
                format!(
                    "Failed to copy {} to {}",
                    source.display(),
                    target.display()
                )
            })?;
        }
    }

    Ok(())
}
