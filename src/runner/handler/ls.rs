// Ls portable handler

use anyhow::{Result, Context, bail};
use std::fs;
use std::path::Path;
use crate::runner::common::entry_exists;
use crate::runner::common::expand_globs;
use crate::utils::PortableToken;

pub fn handle_ls(args: &[PortableToken]) -> Result<()> {
    let mut expanded_args = Vec::new();
    let mut parsing_flags = true;

    for arg in expand_globs(args) {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            bail!("ls: unsupported flag '{}'", arg);
        }

        expanded_args.push(arg);
    }

    if expanded_args.is_empty() {
        expanded_args.push(".".to_string());
    }

    let show_header = expanded_args.len() > 1;
    let mut had_error = false;

    for path_str in expanded_args {
        let path = Path::new(&path_str);
        if !entry_exists(path) {
             eprintln!("ls: {}: No such file or directory", path_str);
             had_error = true;
             continue;
        }

        if path.is_dir() {
            if show_header {
                println!("{}:", path_str);
            }
            
            let mut entries_vec = Vec::new();
            let read_dir = fs::read_dir(path).with_context(|| format!("Failed to read directory: {}", path_str))?;
            
            for entry in read_dir {
                entries_vec.push(entry?.file_name());
            }
            
            // Sort for consistent output
            entries_vec.sort();

            for name in entries_vec {
                println!("{}", name.to_string_lossy());
            }
        } else {
            println!("{}", path_str);
        }
    }

    if had_error {
        bail!("ls: one or more paths could not be read");
    }

    Ok(())
}
