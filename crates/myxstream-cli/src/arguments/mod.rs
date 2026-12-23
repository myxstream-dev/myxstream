//! Parses options, positionals and subcommands from the command tree.
//!
//! Exact option names take precedence over unique prefixes. The parser accepts
//! `--opt=value`, treats signed decimal inputs as positionals unless they name
//! an option, and treats tokens after `--` as arguments. It converts values
//! before checking choices and reports missing required arguments before
//! unrecognised tokens.
//!
//! Each parser classifies tokens, then alternately consumes positionals and
//! options. A subcommand parses the rest of the input. Unconsumed tokens
//! retain the command path that first encountered them.

mod pattern;

use std::collections::HashSet;

use pattern::{Positional, Token, match_partial};

use crate::input_quoting::str_repr;
use crate::number_syntax::{DecimalInteger, looks_like_negative_number, parse_float, parse_int};
use crate::tree::{Action, Arg, Default, Kind, Nargs, Node, ROOT};

/// A parsed argument value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    /// `None` (an absent optional argument without a default).
    None,
    Bool(bool),
    Str(String),
    Int(DecimalInteger),
    Float(f64),
    /// An `append` option or an `nargs="+"` positional.
    List(Vec<Value>),
}

/// The parse result: the parser path from the root to the leaf and the
/// values for that path.
#[derive(Debug)]
pub(crate) struct Parsed {
    nodes: Vec<&'static Node>,
    values: Vec<(&'static str, Value)>,
}

impl Parsed {
    /// The leaf that was selected.
    pub(crate) fn leaf(&self) -> &'static Node {
        self.nodes.last().copied().unwrap_or(&ROOT)
    }

    /// The command words from the root to the leaf (`["deck", "list"]`).
    pub(crate) fn words(&self) -> Vec<&'static str> {
        self.nodes.iter().skip(1).map(|node| node.word).collect()
    }

    /// The value of `dest`, if the namespace has it.
    pub(crate) fn value(&self, dest: &str) -> Option<&Value> {
        self.values
            .iter()
            .find_map(|(key, value)| (*key == dest).then_some(value))
    }

    /// A `str` argument (`None` when absent or `None`).
    pub(crate) fn str(&self, dest: &str) -> Option<&str> {
        match self.value(dest) {
            Some(Value::Str(text)) => Some(text),
            _ => None,
        }
    }

    /// A `store_true` flag.
    pub(crate) fn flag(&self, dest: &str) -> bool {
        matches!(self.value(dest), Some(Value::Bool(true)))
    }

    /// An `int` argument.
    pub(crate) fn int(&self, dest: &str) -> Option<&DecimalInteger> {
        match self.value(dest) {
            Some(Value::Int(value)) => Some(value),
            _ => None,
        }
    }

    /// A `float` argument.
    pub(crate) fn float(&self, dest: &str) -> Option<f64> {
        match self.value(dest) {
            Some(Value::Float(value)) => Some(*value),
            _ => None,
        }
    }

    /// The items of an `append` option or `nargs="+"` positional (empty when
    /// absent).
    pub(crate) fn list(&self, dest: &str) -> &[Value] {
        match self.value(dest) {
            Some(Value::List(items)) => items,
            _ => &[],
        }
    }

    /// The `str` items of a list argument, in command-line order.
    pub(crate) fn strs(&self, dest: &str) -> Vec<&str> {
        self.list(dest)
            .iter()
            .filter_map(|item| match item {
                Value::Str(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// JSON mode: `args.json or args.json_leaf` (`_is_json`).
    pub(crate) fn json(&self) -> bool {
        self.flag("json") || self.flag("json_leaf")
    }

    /// The parsed `--debug` (`args.debug`; an abbreviation counts here,
    /// unlike the literal-token check made before parsing).
    pub(crate) fn debug(&self) -> bool {
        self.flag("debug")
    }
}

/// Why parsing stopped without a result.
#[derive(Debug)]
pub(crate) enum Stop {
    /// `-h`/`--help` was taken: print that parser's help, exit 0.
    Help(Vec<&'static Node>),
    /// `-V`/`--version` was taken at the root: print the version, exit 0.
    Version,
    /// A grammar error reported by the parser at `nodes`.
    Error {
        nodes: Vec<&'static Node>,
        message: String,
    },
}

/// `prog` of the parser at `nodes`: `myxstream` plus the command words.
pub(crate) fn prog(nodes: &[&'static Node]) -> String {
    let mut prog = String::from(ROOT.word);
    for node in nodes.iter().skip(1) {
        prog.push(' ');
        prog.push_str(node.word);
    }
    prog
}

/// Parses `argv[1:]` against the tree (`ArgumentParser.parse_args`).
///
/// # Errors
///
/// [`Stop::Help`] or [`Stop::Version`] for an early exit, [`Stop::Error`] on
/// a grammar error.
pub(crate) fn parse(tokens: &[String]) -> Result<Parsed, Stop> {
    let mut nodes = vec![&ROOT];
    let mut values = Vec::new();
    if let Some(extras) = parse_node(&mut nodes, tokens, &mut values)? {
        return Err(Stop::Error {
            nodes: extras.path,
            message: format!("unrecognized arguments: {}", extras.tokens.join(" ")),
        });
    }
    Ok(Parsed { nodes, values })
}

/// One argument of a parser, including the implicit subcommand positional.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Arg(&'static Arg),
    Subcommand(&'static Node),
}

impl Slot {
    fn dest(self) -> &'static str {
        match self {
            Self::Arg(arg) => arg.dest,
            Self::Subcommand(node) => node.sub.as_ref().map_or("", |sub| sub.dest),
        }
    }

    fn display_name(self) -> String {
        match self {
            Self::Arg(arg) => arg.display_name(),
            Self::Subcommand(_) => String::from("<COMMAND>"),
        }
    }

    fn is_required(self) -> bool {
        match self {
            Self::Arg(arg) if arg.is_positional() => !matches!(arg.nargs, Nargs::Optional),
            Self::Arg(arg) => arg.required,
            Self::Subcommand(_) => true,
        }
    }

    fn shape(self) -> Positional {
        match self {
            Self::Arg(arg) => match arg.nargs {
                Nargs::One => Positional::One,
                Nargs::Optional => Positional::Optional,
                Nargs::OneOrMore => Positional::OneOrMore,
            },
            Self::Subcommand(_) => Positional::Parser,
        }
    }
}

/// An interpretation of an option token (`_parse_optional`'s tuples).
#[derive(Clone, Copy, Debug)]
struct OptionMatch<'a> {
    /// `None`: a token that looks like an option no parser here declares.
    arg: Option<&'static Arg>,
    option_string: &'a str,
    /// `None`, `Some("")` (attached short value) or `Some("=")`.
    sep: Option<&'static str>,
    explicit: Option<&'a str>,
}

/// Leftover tokens and the command that reached the first one.
struct Extras {
    path: Vec<&'static Node>,
    tokens: Vec<String>,
}

/// The parser state for one node (`_parse_known_args`).
struct NodeParse<'a> {
    nodes: &'a mut Vec<&'static Node>,
    path: Vec<&'static Node>,
    node: &'static Node,
    tokens: &'a [String],
    pattern: Vec<Token>,
    options: Vec<Option<Vec<OptionMatch<'a>>>>,
    values: &'a mut Vec<(&'static str, Value)>,
    seen: HashSet<&'static str>,
    seen_non_default: HashSet<&'static str>,
    positionals: Vec<Slot>,
    extras: Vec<String>,
    sub_extras: Option<Extras>,
}

/// Parses `tokens` with the parser `nodes.last()`; pushes the selected
/// subcommand nodes onto `nodes` and stores into `values`. Returns the
/// tokens no parser consumed (`parse_known_args`).
fn parse_node(
    nodes: &mut Vec<&'static Node>,
    tokens: &[String],
    values: &mut Vec<(&'static str, Value)>,
) -> Result<Option<Extras>, Stop> {
    let path = nodes.clone(); // clone: the reporting parser's path outlives the pushes below.
    let Some(&node) = path.last() else {
        return Ok(None);
    };
    // Defaults first (`_parse_known_args2`): every dest not yet present.
    for slot in slots(node) {
        if let Slot::Arg(arg) = slot {
            if matches!(arg.action, Action::Help | Action::Version) {
                continue;
            }
            if !values.iter().any(|(key, _)| *key == arg.dest) {
                values.push((arg.dest, default_value(arg.default)));
            }
        } else if !values.iter().any(|(key, _)| *key == slot.dest()) {
            values.push((slot.dest(), Value::None));
        }
    }
    let mut pattern = Vec::with_capacity(tokens.len());
    let mut options = Vec::with_capacity(tokens.len());
    let mut after_double_dash = false;
    let mut forced_argument = false;
    for token in tokens {
        if forced_argument {
            forced_argument = false;
            pattern.push(Token::Argument);
            options.push(None);
        } else if after_double_dash {
            pattern.push(Token::Argument);
            options.push(None);
        } else if token == "--" {
            after_double_dash = true;
            pattern.push(Token::DoubleDash);
            options.push(None);
        } else {
            let matches = classify(node, token);
            forced_argument = matches.as_ref().is_some_and(|matches| {
                matches.len() == 1
                    && matches.first().is_some_and(|matched| {
                        matched.arg.is_some_and(|arg| arg.any_next) && matched.explicit.is_none()
                    })
            });
            pattern.push(if matches.is_some() {
                Token::Option
            } else {
                Token::Argument
            });
            options.push(matches);
        }
    }
    let positionals = slots(node)
        .filter(|slot| match slot {
            Slot::Arg(arg) => arg.is_positional(),
            Slot::Subcommand(_) => true,
        })
        .collect();
    let mut state = NodeParse {
        nodes,
        path,
        node,
        tokens,
        pattern,
        options,
        values,
        seen: HashSet::new(),
        seen_non_default: HashSet::new(),
        positionals,
        extras: Vec::new(),
        sub_extras: None,
    };
    state.run()?;
    let NodeParse {
        path,
        mut extras,
        sub_extras,
        ..
    } = state;
    if extras.is_empty() {
        return Ok(sub_extras);
    }
    if let Some(child) = sub_extras {
        extras.extend(child.tokens);
    }
    Ok(Some(Extras {
        path,
        tokens: extras,
    }))
}

/// The parser's actions in declaration order: help, the leaf `--json`, the
/// declared arguments, then a group's subcommand positional.
fn slots(node: &'static Node) -> impl Iterator<Item = Slot> {
    node.all_args()
        .map(Slot::Arg)
        .chain(node.sub.as_ref().map(|_| Slot::Subcommand(node)))
}

fn default_value(default: Default) -> Value {
    match default {
        Default::None => Value::None,
        Default::False => Value::Bool(false),
        Default::Str(text) => Value::Str(text.to_owned()),
        Default::Int(value) => Value::Int(DecimalInteger::from_i64(value)),
        Default::Float(value) => Value::Float(value),
        Default::EmptyList => Value::List(Vec::new()),
    }
}

/// The option strings of `node`, in declaration order
/// (`_option_string_actions`).
fn option_strings(node: &'static Node) -> impl Iterator<Item = (&'static str, &'static Arg)> {
    node.all_args()
        .flat_map(|arg| arg.flags.iter().map(move |flag| (*flag, arg)))
}

fn find_option(node: &'static Node, option: &str) -> Option<&'static Arg> {
    option_strings(node).find_map(|(flag, arg)| (flag == option).then_some(arg))
}

/// `_parse_optional`: `None` for an argument, else the interpretations of
/// an option token.
fn classify<'a>(node: &'static Node, token: &'a str) -> Option<Vec<OptionMatch<'a>>> {
    if !token.starts_with('-') {
        return None;
    }
    if let Some(arg) = find_option(node, token) {
        return Some(vec![OptionMatch {
            arg: Some(arg),
            option_string: token,
            sep: None,
            explicit: None,
        }]);
    }
    if token.chars().count() == 1 {
        return None;
    }
    if let Some((option, explicit)) = token.split_once('=')
        && let Some(arg) = find_option(node, option)
    {
        return Some(vec![OptionMatch {
            arg: Some(arg),
            option_string: option,
            sep: Some("="),
            explicit: Some(explicit),
        }]);
    }
    let tuples = option_tuples(node, token);
    if !tuples.is_empty() {
        return Some(tuples);
    }
    // No option in this tree looks like a negative number.
    if looks_like_negative_number(token) {
        return None;
    }
    if token.contains(' ') {
        return None;
    }
    Some(vec![OptionMatch {
        arg: None,
        option_string: token,
        sep: None,
        explicit: None,
    }])
}

/// `_get_option_tuples` with `allow_abbrev=True`.
fn option_tuples<'a>(node: &'static Node, token: &'a str) -> Vec<OptionMatch<'a>> {
    let (prefix, sep, explicit) = match token.split_once('=') {
        Some((prefix, explicit)) => (prefix, Some("="), Some(explicit)),
        None => (token, None, None),
    };
    let mut result = Vec::new();
    if token.starts_with("--") {
        for (flag, arg) in option_strings(node) {
            if flag.starts_with(prefix) {
                result.push(OptionMatch {
                    arg: Some(arg),
                    option_string: flag,
                    sep,
                    explicit,
                });
            }
        }
    } else {
        // A single-dash token: `-x...` is `-x` with an attached value, or a
        // prefix of a longer single-dash option.
        let split = token
            .char_indices()
            .nth(2)
            .map_or(token.len(), |(index, _)| index);
        let (short, attached) = token.split_at(split);
        for (flag, arg) in option_strings(node) {
            if flag == short {
                result.push(OptionMatch {
                    arg: Some(arg),
                    option_string: flag,
                    sep: Some(""),
                    explicit: Some(attached),
                });
            } else if flag.starts_with(prefix) {
                result.push(OptionMatch {
                    arg: Some(arg),
                    option_string: flag,
                    sep,
                    explicit,
                });
            }
        }
    }
    result
}

fn argument_error(arg: Slot, message: &str) -> String {
    format!("argument {}: {message}", arg.display_name())
}

impl<'a> NodeParse<'a> {
    fn error(&self, message: String) -> Stop {
        Stop::Error {
            nodes: self.path.clone(), // clone: the error owns the reporting parser's path.
            message,
        }
    }

    fn run(&mut self) -> Result<(), Stop> {
        let option_indices: Vec<usize> = self
            .options
            .iter()
            .enumerate()
            .filter_map(|(index, matches)| matches.as_ref().map(|_| index))
            .collect();
        let max_option = option_indices.last().copied();
        let mut start = 0;
        while let Some(max_option) = max_option
            && start <= max_option
        {
            let next_option = option_indices
                .iter()
                .copied()
                .find(|index| *index >= start)
                .unwrap_or(max_option);
            if start != next_option {
                let end = self.consume_positionals(start)?;
                if end > start {
                    start = end;
                    continue;
                }
                start = end;
            }
            if self.options.get(start).is_none_or(Option::is_none) {
                let strings = self.tokens.get(start..next_option).unwrap_or_default();
                self.extras.extend(strings.iter().cloned());
                start = next_option;
            }
            start = self.consume_optional(start)?;
        }
        let stop = self.consume_positionals(start)?;
        self.extras
            .extend(self.tokens.get(stop..).unwrap_or_default().iter().cloned());
        self.check_required()
    }

    /// `consume_optional`.
    fn consume_optional(&mut self, start: usize) -> Result<usize, Stop> {
        let Some(first) = self.unique_option_match(start)? else {
            return Ok(start + 1);
        };
        let OptionMatch {
            mut arg,
            option_string,
            mut sep,
            mut explicit,
        } = first;
        let mut short = option_string
            .chars()
            .nth(1)
            .is_some_and(|second| second != '-');
        let mut taken: Vec<(&'static Arg, Vec<String>)> = Vec::new();
        let stop;
        loop {
            let Some(current) = arg else {
                if let Some(Slot::Arg(positional)) = self.positionals.first().copied()
                    && positional.any_next
                {
                    self.positionals.remove(0);
                    let value = self.tokens.get(start).cloned().unwrap_or_default();
                    self.take_action(Slot::Arg(positional), &[value], false)?;
                    return Ok(start + 1);
                }
                self.extras
                    .push(self.tokens.get(start).cloned().unwrap_or_default());
                return Ok(start + 1);
            };
            let count = usize::from(current.takes_value());
            if let Some(value) = explicit.take() {
                if count == 0 && short && !value.is_empty() {
                    if sep == Some("=") || value.starts_with('-') {
                        return Err(self.error(argument_error(
                            Slot::Arg(current),
                            &format!("ignored explicit argument {}", str_repr(value)),
                        )));
                    }
                    taken.push((current, Vec::new()));
                    let mut rest = value.chars();
                    let next = rest.next().unwrap_or_default();
                    let rest = rest.as_str();
                    let option_string = format!("-{next}");
                    if let Some(found) = find_option(self.node, &option_string) {
                        arg = Some(found);
                        short = next != '-';
                        if rest.is_empty() {
                            sep = None;
                            explicit = None;
                        } else if let Some(after) = rest.strip_prefix('=') {
                            sep = Some("=");
                            explicit = Some(after);
                        } else {
                            sep = Some("");
                            explicit = Some(rest);
                        }
                    } else {
                        self.extras.push(format!("-{next}{rest}"));
                        stop = start + 1;
                        break;
                    }
                } else if count == 1 {
                    taken.push((current, vec![value.to_owned()]));
                    stop = start + 1;
                    break;
                } else {
                    return Err(self.error(argument_error(
                        Slot::Arg(current),
                        &format!("ignored explicit argument {}", str_repr(value)),
                    )));
                }
            } else {
                let available = self.pattern.get(start + 1).copied();
                if count == 1
                    && (available.is_none()
                        || available != Some(Token::Argument) && !current.any_next)
                {
                    return Err(
                        self.error(argument_error(Slot::Arg(current), "expected one argument"))
                    );
                }
                let values = self
                    .tokens
                    .get(start + 1..start + 1 + count)
                    .unwrap_or_default()
                    .to_vec();
                taken.push((current, values));
                stop = start + 1 + count;
                break;
            }
        }
        for (current, values) in taken {
            self.take_action(Slot::Arg(current), &values, true)?;
        }
        Ok(stop)
    }

    /// The sole interpretation of an option token, or an ambiguity error.
    fn unique_option_match(&self, start: usize) -> Result<Option<OptionMatch<'a>>, Stop> {
        let matches = self
            .options
            .get(start)
            .and_then(Option::as_deref)
            .unwrap_or_default();
        if matches.len() > 1 {
            let candidates: Vec<&str> = matches
                .iter()
                .map(|candidate| candidate.option_string)
                .collect();
            let token = self.tokens.get(start).map_or("", String::as_str);
            return Err(self.error(format!(
                "ambiguous option: {token} could match {}",
                candidates.join(", ")
            )));
        }
        Ok(matches.first().copied())
    }

    /// `consume_positionals`.
    fn consume_positionals(&mut self, mut start: usize) -> Result<usize, Stop> {
        let shapes: Vec<Positional> = self.positionals.iter().map(|slot| slot.shape()).collect();
        let counts = match_partial(&shapes, self.pattern.get(start..).unwrap_or_default());
        let consumed: Vec<Slot> = self.positionals.drain(..counts.len()).collect();
        for (slot, count) in consumed.into_iter().zip(counts) {
            let mut args = self
                .tokens
                .get(start..start + count)
                .unwrap_or_default()
                .to_vec();
            let has_double_dash = self
                .pattern
                .get(start..start + count)
                .unwrap_or_default()
                .contains(&Token::DoubleDash);
            let strip = match slot {
                Slot::Subcommand(_) => self.pattern.get(start) == Some(&Token::DoubleDash),
                Slot::Arg(_) => has_double_dash,
            };
            if strip && let Some(position) = args.iter().position(|token| token == "--") {
                args.remove(position);
            }
            start += count;
            self.take_action(slot, &args, false)?;
        }
        Ok(start)
    }

    /// `take_action`: convert, check conflicts, store.
    fn take_action(&mut self, slot: Slot, args: &[String], is_option: bool) -> Result<(), Stop> {
        self.seen.insert(slot.dest());
        if let Slot::Subcommand(node) = slot {
            return self.take_subcommand(node, args);
        }
        let Slot::Arg(arg) = slot else {
            return Ok(());
        };
        let value = self.get_values(arg, args)?;
        if is_option || !args.is_empty() {
            self.seen_non_default.insert(arg.dest);
            for group in self.node.exclusive {
                if !group.members.contains(&arg.dest) {
                    continue;
                }
                for other in group.members {
                    if *other != arg.dest && self.seen_non_default.contains(other) {
                        let name = self
                            .node
                            .args
                            .iter()
                            .find(|candidate| candidate.dest == *other)
                            .map_or_else(|| (*other).to_owned(), Arg::display_name);
                        return Err(self.error(argument_error(
                            slot,
                            &format!("not allowed with argument {name}"),
                        )));
                    }
                }
            }
        }
        match arg.action {
            Action::Help => return Err(Stop::Help(self.path.clone())), // clone: the help names its parser.
            Action::Version => return Err(Stop::Version),
            Action::Store => self.set(arg.dest, value),
            Action::StoreTrue => self.set(arg.dest, Value::Bool(true)),
            Action::Append => {
                if let Some((_, Value::List(items))) =
                    self.values.iter_mut().find(|(key, _)| *key == arg.dest)
                {
                    items.push(value);
                } else {
                    self.set(arg.dest, Value::List(vec![value]));
                }
            }
        }
        Ok(())
    }

    /// `_SubParsersAction.__call__`.
    fn take_subcommand(&mut self, node: &'static Node, args: &[String]) -> Result<(), Stop> {
        let Some(sub) = node.sub.as_ref() else {
            return Ok(());
        };
        let word = args.first().cloned().unwrap_or_default();
        let Some(child) = node.child(&word) else {
            let choices: Vec<String> = sub
                .children
                .iter()
                .map(|child| str_repr(child.word))
                .collect();
            return Err(self.error(argument_error(
                Slot::Subcommand(node),
                &format!(
                    "invalid choice: {} (choose from {})",
                    str_repr(&word),
                    choices.join(", ")
                ),
            )));
        };
        self.set(sub.dest, Value::Str(word));
        self.nodes.push(child);
        let mut sub_values = Vec::new();
        let rest = args.get(1..).unwrap_or_default();
        let extras = parse_node(self.nodes, rest, &mut sub_values)?;
        for (key, value) in sub_values {
            self.set(key, value);
        }
        self.sub_extras = extras;
        Ok(())
    }

    fn set(&mut self, dest: &'static str, value: Value) {
        if let Some(slot) = self.values.iter_mut().find(|(key, _)| *key == dest) {
            slot.1 = value;
        } else {
            self.values.push((dest, value));
        }
    }

    /// `_get_values` for this tree's nargs.
    fn get_values(&self, arg: &'static Arg, args: &[String]) -> Result<Value, Stop> {
        if matches!(
            arg.action,
            Action::Help | Action::Version | Action::StoreTrue
        ) {
            return Ok(Value::None);
        }
        match (args, arg.nargs) {
            ([], Nargs::Optional) => match arg.default {
                Default::Str(text) => self.get_value(arg, text),
                other => Ok(default_value(other)),
            },
            ([single], Nargs::One | Nargs::Optional) => {
                let value = self.get_value(arg, single)?;
                self.check_value(arg, &value)?;
                Ok(value)
            }
            _ => {
                let mut items = Vec::with_capacity(args.len());
                for item in args {
                    items.push(self.get_value(arg, item)?);
                }
                for item in &items {
                    self.check_value(arg, item)?;
                }
                Ok(Value::List(items))
            }
        }
    }

    /// `_get_value`: the `type=` conversion.
    fn get_value(&self, arg: &'static Arg, raw: &str) -> Result<Value, Stop> {
        let converted = match arg.kind {
            Kind::Str => Some(Value::Str(raw.to_owned())),
            Kind::Int => parse_int(raw).map(Value::Int),
            Kind::Float => parse_float(raw).map(Value::Float),
        };
        converted.ok_or_else(|| {
            let kind = if matches!(arg.kind, Kind::Int) {
                "int"
            } else {
                "float"
            };
            self.error(argument_error(
                Slot::Arg(arg),
                &format!("invalid {kind} value: {}", str_repr(raw)),
            ))
        })
    }

    /// `_check_value`: `choices`, compared with the converted value's
    /// `str()`.
    fn check_value(&self, arg: &'static Arg, value: &Value) -> Result<(), Stop> {
        let Some(choices) = arg.choices else {
            return Ok(());
        };
        // Choices in the command tree are tokens. A converted argument
        // reaches this check one token at a time.
        let number;
        let text = match value {
            Value::Str(text) => text.as_str(),
            Value::Int(value) => value.as_str(),
            Value::Float(value) => {
                number = value.to_string();
                &number
            }
            _ => return Ok(()),
        };
        if choices.contains(&text) {
            return Ok(());
        }
        let listed: Vec<String> = choices.iter().map(|choice| str_repr(choice)).collect();
        Err(self.error(argument_error(
            Slot::Arg(arg),
            &format!(
                "invalid choice: {} (choose from {})",
                str_repr(text),
                listed.join(", ")
            ),
        )))
    }

    /// The end of `_parse_known_args`: required arguments, string defaults,
    /// required groups.
    fn check_required(&mut self) -> Result<(), Stop> {
        let mut missing = Vec::new();
        for slot in slots(self.node) {
            if self.seen.contains(slot.dest()) {
                continue;
            }
            // A stray option can explain the missing command. Keep
            // required-argument precedence for every other slot.
            if slot.is_required()
                && (!matches!(slot, Slot::Subcommand(_)) || self.extras.is_empty())
            {
                missing.push(slot.display_name());
            } else if let Slot::Arg(arg) = slot
                && let Default::Str(text) = arg.default
                && !matches!(arg.kind, Kind::Str)
            {
                let value = self.get_value(arg, text)?;
                self.set(arg.dest, value);
            }
        }
        for group in self.node.exclusive {
            if group.required
                && !group
                    .members
                    .iter()
                    .any(|member| self.seen_non_default.contains(member))
            {
                missing.push(crate::help::render_exclusive(self.node, group));
            }
        }
        if !missing.is_empty() {
            return Err(self.error(format!(
                "the following arguments are required: {}",
                missing.join(", ")
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
