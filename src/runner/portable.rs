use anyhow::{Result, bail};
use crate::runner::handler::cp::handle_cp;
use crate::runner::handler::mkdir::handle_mkdir;
use crate::runner::handler::rm::handle_rm;
use crate::runner::handler::ls::handle_ls;
use crate::runner::handler::mv::handle_mv;
use crate::runner::handler::cat::handle_cat;
use crate::utils::PortableToken;

const SHELL_OPERATORS: &[&str] = &[
    "&&", "||", ";", "|", "&", ">", "<", ">>", "2>", "2>>", "<<",
];

/// The shell operator attached to unquoted command text, if any.
///
/// Operators glued to a word (`foo&&echo`) are shell syntax smuggled into a
/// portable command; quoted or escaped text never counts because it keeps its
/// literal meaning.
fn attached_operator(token: &PortableToken) -> Option<&'static str> {
    let raw = token.raw_text();
    let mut best: Option<(usize, usize, &'static str)> = None;
    for operator in SHELL_OPERATORS {
        if let Some(position) = raw.find(operator) {
            let better = match best {
                Some((best_position, best_len, _)) => {
                    position < best_position
                        || (position == best_position && operator.len() > best_len)
                }
                None => true,
            };
            if better {
                best = Some((position, operator.len(), operator));
            }
        }
    }
    best.map(|(_, _, operator)| operator)
}

pub fn run_portable_command(args: &[PortableToken]) -> Result<()> {
    let Some(command) = args.first() else {
        return Ok(());
    };

    let operator = args
        .iter()
        .find_map(|arg| {
            let is_command_text = !arg.raw_text().is_empty();
            SHELL_OPERATORS
                .iter()
                .find(|operator| is_command_text && arg.value == **operator)
                .copied()
        })
        .or_else(|| args.iter().find_map(attached_operator));
    if let Some(operator) = operator {
        let display: Vec<String> = args.iter().map(|arg| arg.value.clone()).collect();
        bail!(
            "Portable command '{}' cannot be combined with shell operator '{}'; use a separate command entry or a shell command",
            display.join(" "),
            operator
        );
    }

    // The runner emits the redacted raw/expanded trace lines before dispatch.
    match command.value.as_str() {
        "p:rm" => handle_rm(&args[1..]),
        "p:mkdir" => handle_mkdir(&args[1..]),
        "p:cp" => handle_cp(&args[1..]),
        "p:ls" => handle_ls(&args[1..]),
        "p:mv" => handle_mv(&args[1..]),
        "p:cat" => handle_cat(&args[1..]),
        _ => bail!("Unknown portable command: {}", command.value),
    }
}
