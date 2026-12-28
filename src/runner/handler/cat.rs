// Cat portable handler

use anyhow::{Result, bail};
use std::fs;
use std::io;
use std::path::Path;
use crate::runner::common::expand_globs;
use crate::utils::PortableToken;

pub fn handle_cat(args: &[PortableToken]) -> Result<()> {
    let mut expanded_args = Vec::new();
    let mut parsing_flags = true;

    for arg in expand_globs(args) {
        if parsing_flags && arg == "--" {
            parsing_flags = false;
            continue;
        }

        if parsing_flags && arg.starts_with('-') && arg != "-" {
            bail!("cat: unsupported flag '{}'", arg);
        }

        expanded_args.push(arg);
    }

    if expanded_args.is_empty() {
        bail!("cat: missing file operand");
    }

    let mut had_error = false;

    for filename in &expanded_args {
        let path = Path::new(filename);
        if !path.exists() {
            eprintln!("cat: {}: No such file", filename);
            had_error = true;
            continue;
        }

        if path.is_dir() {
            eprintln!("cat: {}: Is a directory", filename);
            had_error = true;
            continue;
        }

        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("cat: {}: {}", filename, error);
                had_error = true;
                continue;
            }
        };

        if let Err(error) = io::copy(&mut file, &mut io::stdout()) {
            eprintln!("cat: {}: {}", filename, error);
            had_error = true;
        }
    }

    if had_error {
        bail!("cat: one or more files could not be read");
    }

    Ok(())
}
