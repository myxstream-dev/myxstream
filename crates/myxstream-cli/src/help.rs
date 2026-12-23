//! Help and usage text from clap.
//!
//! A `clap::Command` is built from the same tree node the parser used and only
//! `render_help`/`render_usage` are called; clap never parses user input.
//!
//! **Width and colour rule** (reproducible on every terminal): clap is built
//! without `wrap_help` and without `color`, and every command sets
//! `term_width(100)`. So help is plain text (no ANSI escapes), never wrapped
//! (help strings stay on one line), its column layout
//! is computed for 100 columns, and neither `COLUMNS` nor the terminal size
//! of stdout changes a byte of it. The per-node help reference files are
//! generated under that rule (byte-gated).

use clap::builder::PossibleValuesParser;
use clap::{ArgAction, ArgGroup, Command};

use crate::arguments::prog;
use crate::tree::{Action, Arg, Exclusive, Nargs, Node};

/// The fixed layout width (see the module documentation).
pub(crate) const HELP_WIDTH: usize = 100;

/// Group ids for the clap command; this tree has at most one exclusive group
/// per node.
const GROUP_IDS: [&str; 4] = ["exclusive-1", "exclusive-2", "exclusive-3", "exclusive-4"];

/// The clap command of the parser at `nodes` (root first).
fn command(nodes: &[&'static Node]) -> Option<Command> {
    let node = nodes.last()?;
    let mut command = Command::new(node.word)
        .bin_name(prog(nodes))
        .disable_help_flag(true)
        .disable_help_subcommand(true)
        .disable_version_flag(true)
        .term_width(HELP_WIDTH);
    let description = if let Some(summary) = node.help.filter(|_| node.sub.is_none()) {
        let detail = node.description.unwrap_or_default();
        if detail.is_empty() {
            Some(summary.to_owned())
        } else {
            Some(format!("{summary}\n\n{detail}"))
        }
    } else {
        node.description.map(str::to_owned)
    };
    if let Some(description) = description {
        command = command.about(description).help_template(
            "{usage-heading} {usage}\n\n{about-with-newline}\n{all-args}{after-help}",
        );
    }
    for arg in node.all_args() {
        if matches!(arg.action, Action::Version) {
            command = command.version(env!("CARGO_PKG_VERSION"));
        }
        command = command.arg(clap_arg(arg));
    }
    for (group, id) in node.exclusive.iter().zip(GROUP_IDS) {
        command = command.group(
            ArgGroup::new(id)
                .args(group.members.iter().copied())
                .required(group.required)
                .multiple(false),
        );
    }
    if let Some(sub) = &node.sub {
        command = command.subcommand_required(true);
        for child in sub.children {
            let mut listed = Command::new(child.word);
            if let Some(help) = child.help {
                listed = listed.about(help);
            }
            command = command.subcommand(listed);
        }
    }
    Some(command)
}

fn clap_arg(arg: &'static Arg) -> clap::Arg {
    let mut built = clap::Arg::new(arg.dest);
    for flag in arg.flags {
        if let Some(long) = flag.strip_prefix("--") {
            built = built.long(long);
        } else if let Some(short) = flag.strip_prefix('-').and_then(|rest| rest.chars().next()) {
            built = built.short(short);
        }
    }
    built = match arg.action {
        Action::Help => built.action(ArgAction::Help),
        Action::Version => built.action(ArgAction::Version),
        Action::StoreTrue => built.action(ArgAction::SetTrue),
        Action::Append => built.action(ArgAction::Append),
        Action::Store => built.action(ArgAction::Set),
    };
    if arg.takes_value() {
        built = built.value_name(arg.metavar.unwrap_or(arg.dest));
        // An optional positional is one value that is not required.
        if matches!(arg.nargs, Nargs::OneOrMore) {
            built = built.num_args(1..);
        }
        if let Some(choices) = arg.choices {
            built = built.value_parser(PossibleValuesParser::new(choices.iter().copied()));
        }
    }
    let required = if arg.is_positional() {
        !matches!(arg.nargs, Nargs::Optional)
    } else {
        arg.required
    };
    built = built.required(required);
    if let Some(help) = arg.help {
        built = built.help(help);
    }
    built
}

/// Formats a required either-or group as clap does in the usage line.
pub(crate) fn render_exclusive(node: &Node, group: &Exclusive) -> String {
    let mut command = Command::new(node.word).args(node.args.iter().map(clap_arg));
    command.build();
    let members: Vec<String> = group
        .members
        .iter()
        .filter_map(|member| command.get_arguments().find(|arg| arg.get_id() == *member))
        .map(ToString::to_string)
        .collect();
    format!("<{}>", members.join("|"))
}

/// The help text of the parser at `nodes`, ending in exactly one newline.
pub(crate) fn render_help(nodes: &[&'static Node]) -> String {
    let (Some(node), Some(mut command)) = (nodes.last(), command(nodes)) else {
        return String::new();
    };
    let mut after_help = node
        .help_details
        .map_or_else(String::new, |render| render());
    if !node.examples.is_empty() {
        if !after_help.is_empty() {
            after_help.push_str("\n\n");
        }
        after_help.push_str("Examples:\n  ");
        after_help.push_str(&node.examples.join("\n  "));
    }
    if !after_help.is_empty() {
        command = command.after_help(after_help);
    }
    let mut text = command.render_help().to_string();
    while text.ends_with('\n') {
        text.pop();
    }
    text.push('\n');
    text
}

/// The usage block of the parser at `nodes`, printed before a grammar error
/// without a trailing newline.
pub(crate) fn render_usage(nodes: &[&'static Node]) -> String {
    let Some(mut command) = command(nodes) else {
        return String::new();
    };
    let mut text = command.render_usage().to_string();
    while text.ends_with('\n') {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests;
