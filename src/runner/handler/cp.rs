// Cp portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use std::path::Path;

/// True when both paths resolve to the same file, even through hard links.
#[cfg(unix)]
fn same_file(source: &Path, target: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(source), fs::metadata(target)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_source: &Path, _target: &Path) -> bool {
    false
}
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
            if same_file(&source, &target) {
                bail!(
                    "cp: '{}' and '{}' are the same file",
                    source.display(),
                    target.display()
                );
            }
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
