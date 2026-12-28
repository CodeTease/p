use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use glob::{glob, Pattern};
use crate::utils::PortableToken;

/// Expand unquoted patterns while keeping quoted, escaped, and substituted
/// data literal.
///
/// Only text the command itself wrote unquoted takes part in glob expansion;
/// quoted words, backslash escapes, positional arguments, and interpolated
/// environment values keep their literal meaning, so `p:rm -rf $1` invoked with
/// `-- '*'` removes that one file name instead of everything it matches.
/// True when the path itself exists, following no symlink.
///
/// `Path::exists` reports a dangling symlink as missing, which makes `rm`,
/// `mv`, and `ls` refuse the link itself.
pub fn entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn expand_globs(args: &[PortableToken]) -> Vec<String> {
    let mut expanded_args = Vec::new();

    for token in args {
        // Skip flags
        if token.value.starts_with('-') {
            expanded_args.push(token.value.clone());
            continue;
        }

        // Build one pattern: unquoted runs stay patterns, everything else is
        // escaped so it can only match itself.
        let mut pattern = String::new();
        let mut unquoted_metachars = false;
        for seg in &token.segs {
            if seg.data {
                pattern.push_str(&Pattern::escape(&seg.text));
            } else {
                unquoted_metachars |= seg.text.contains(['*', '?', '[']);
                pattern.push_str(&seg.text);
            }
        }

        if !unquoted_metachars {
            expanded_args.push(token.value.clone());
            continue;
        }

        match glob(&pattern) {
            Ok(paths) => {
                let mut matched_paths = Vec::new();
                for path in paths.flatten() {
                    matched_paths.push(path.to_string_lossy().to_string());
                }

                if matched_paths.is_empty() {
                    // No matches found, keep original argument (bash behavior)
                    expanded_args.push(token.value.clone());
                } else {
                    // Sort to ensure deterministic behavior (like shell expansion)
                    matched_paths.sort();
                    expanded_args.extend(matched_paths);
                }
            }
            Err(_) => {
                // Invalid pattern, keep original argument
                expanded_args.push(token.value.clone());
            }
        }
    }
    expanded_args
}

/// Resolve the source/destination pairs for cp and mv.
///
/// The last argument is the destination. With multiple sources it must be an
/// existing directory; otherwise every source is written to that exact path.
/// Each source is checked for existence before any copy or move starts.
pub fn resolve_targets(paths: &[String]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let (destination, sources) = paths
        .split_last()
        .context("Expected at least a source and a destination")?;
    if sources.is_empty() {
        bail!("Expected at least a source and a destination");
    }

    let destination = PathBuf::from(destination);
    let destination_is_dir = destination.is_dir();

    if sources.len() > 1 && !destination_is_dir {
        bail!("Target '{}' is not a directory", destination.display());
    }

    let mut targets = Vec::with_capacity(sources.len());
    for source in sources {
        let source_path = PathBuf::from(source);
        if !entry_exists(&source_path) {
            bail!("Source not found: {}", source);
        }

        let target = if destination_is_dir {
            destination.join(
                source_path
                    .file_name()
                    .context("Invalid source filename")?,
            )
        } else {
            destination.clone()
        };
        targets.push((source_path, target));
    }

    Ok(targets)
}

/// Reject copying a directory into itself (or one of its descendants).
///
/// `copy_dir_recursive` would otherwise see the newly created destination
/// while iterating and recurse until the OS path limit is reached.
pub fn ensure_destination_outside_source(source: &Path, target: &Path) -> Result<()> {
    let source_abs = fs::canonicalize(source)
        .with_context(|| format!("Failed to resolve source: {}", source.display()))?;
    let target_abs = absolute_path(target)?;

    if target_abs.starts_with(&source_abs) {
        bail!("Cannot copy '{}' into itself", source.display());
    }

    Ok(())
}

fn absolute_path(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return fs::canonicalize(path)
            .with_context(|| format!("Failed to resolve path: {}", path.display()));
    }

    let file_name = path.file_name().context("Invalid destination")?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Ok(absolute_path(parent)?.join(file_name))
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !dst.exists() {
        fs::create_dir_all(dst)?;
    }

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::{PortableToken, Seg};
    use std::fs::File;

    fn plain(text: &str) -> PortableToken {
        PortableToken {
            value: text.to_string(),
            segs: vec![Seg {
                text: text.to_string(),
                data: false,
            }],
        }
    }

    #[test]
    fn test_expand_globs() {
        // Setup
        let _ = File::create("test_glob_a.tmp");
        let _ = File::create("test_glob_b.tmp");

        let args = vec![plain("test_glob_*.tmp")];
        let expanded = expand_globs(&args);

        // Teardown
        let _ = fs::remove_file("test_glob_a.tmp");
        let _ = fs::remove_file("test_glob_b.tmp");

        assert_eq!(expanded.len(), 2);
        assert!(expanded.contains(&"test_glob_a.tmp".to_string()));
        assert!(expanded.contains(&"test_glob_b.tmp".to_string()));
    }

    #[test]
    fn test_expand_globs_no_match() {
        let args = vec![plain("*.nomatch")];
        let expanded = expand_globs(&args);
        assert_eq!(expanded.len(), 1);
        assert_eq!(expanded[0], "*.nomatch");
    }
}
