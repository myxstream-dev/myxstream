//! The one declarative command tree: the single source for
//! parsing (`crate::arguments`) and for help and usage (`crate::help`).
//!
//! Every parser node is declared here. Arguments
//! are listed in declaration order:
//! Missing required arguments are reported in that order.
//!
//! The tree is split by owning unit so later units never collide:
//! [`root`], [`audio`], [`surfaces`] (gui, bar, virtual-deck, doctor, diagnostics,
//! config),
//! [`deck_core`], [`deck_authoring`] and [`deck_package`].

pub(crate) mod audio;
mod deck_action_help;
pub(crate) mod deck_authoring;
pub(crate) mod deck_core;
pub(crate) mod deck_package;
mod omarchy;
pub(crate) mod root;
pub(crate) mod surfaces;

pub(crate) use root::ROOT;

const SERIAL_HELP: &str = "Deck serial from devices[].serial in deck list --json";
const CATALOG_REVISION_HELP: &str =
    "Expected catalogue revision from catalogRevision in deck status --json";

/// Help texts that name a desktop platform. Their values are
/// declared in the platform module; the tree reads them through this neutral
/// type, so the platform name stays inside its seam.
#[derive(Debug)]
pub(crate) struct DesktopText;

/// One parser node: the root, a group (a node with a required subcommand) or
/// a leaf.
pub(crate) struct Node {
    /// The command words joined by `.`: `root`, `channel`, `deck.key.set`.
    pub(crate) id: &'static str,
    /// The command word (`myxstream` for the root).
    pub(crate) word: &'static str,
    /// The help line the parent lists for this node; `None` = "—".
    pub(crate) help: Option<&'static str>,
    /// The description shown under usage in this node's own help.
    pub(crate) description: Option<&'static str>,
    /// Additional help generated from embedded data, shown before examples.
    pub(crate) help_details: Option<fn() -> String>,
    /// Complete command lines shown after the options.
    pub(crate) examples: &'static [&'static str],
    /// Options and positionals in declaration order. The built-in `-h/--help`
    /// and the leaf `--json` are implied (see [`Node::implicit_args`]).
    pub(crate) args: &'static [Arg],
    /// Mutually exclusive groups, by member `dest`.
    pub(crate) exclusive: &'static [Exclusive],
    /// The required subcommand of a group.
    pub(crate) sub: Option<Sub>,
}

impl std::fmt::Debug for Node {
    /// The id only: a node's children would print the whole tree.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Node({})", self.id)
    }
}

/// A group's required subcommand positional.
#[derive(Debug)]
pub(crate) struct Sub {
    /// The positional's internal `dest` (`op`, `group`).
    pub(crate) dest: &'static str,
    /// The children in declaration order (the choice order of messages).
    pub(crate) children: &'static [&'static Node],
}

/// How the parser handles an option.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    /// `store` (the default): keep the last value.
    Store,
    /// `store_true`: a flag without a value.
    StoreTrue,
    /// `append`: accumulate values in command-line order.
    Append,
    /// The built-in `-h/--help`.
    Help,
    /// The root `-V/--version`.
    Version,
}

/// How many values an argument takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Nargs {
    /// `None`: exactly one (zero for `store_true` and help).
    One,
    /// `?`: zero or one (positionals only in this tree).
    Optional,
    /// `+`: one or more (positionals only in this tree).
    OneOrMore,
}

/// Argument conversion, applied before checking the allowed choices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    /// `str` (no conversion).
    Str,
    /// A signed decimal integer.
    Int,
    /// A floating-point number.
    Float,
}

/// The value a `dest` holds when its argument is not given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Default {
    /// No default value.
    None,
    /// `False` (every `store_true` flag).
    False,
    /// A string default (converted by [`Kind`] when the argument is absent).
    Str(&'static str),
    /// An integer default.
    Int(i64),
    /// A float default.
    Float(f64),
    /// `[]`.
    EmptyList,
}

/// One argument of a node.
#[derive(Debug)]
pub(crate) struct Arg {
    /// Option strings; empty for a positional.
    pub(crate) flags: &'static [&'static str],
    /// The namespace attribute.
    pub(crate) dest: &'static str,
    pub(crate) action: Action,
    pub(crate) nargs: Nargs,
    pub(crate) kind: Kind,
    /// The allowed values, compared with the converted value's `str()`. An
    /// `int` argument with `choices=range(a, b)` lists the decimal strings.
    pub(crate) choices: Option<&'static [&'static str]>,
    pub(crate) default: Default,
    /// `required=True` (options; positionals are required unless `?`).
    pub(crate) required: bool,
    pub(crate) metavar: Option<&'static str>,
    pub(crate) help: Option<&'static str>,
    /// Consume the following token as data even when it looks like an option.
    pub(crate) any_next: bool,
}

/// A mutually exclusive group.
#[derive(Debug)]
pub(crate) struct Exclusive {
    /// Member `dest`s in declaration order.
    pub(crate) members: &'static [&'static str],
    /// `required=True`: one member must be given.
    pub(crate) required: bool,
}

impl Exclusive {
    pub(crate) const fn required(members: &'static [&'static str]) -> Self {
        Self {
            members,
            required: true,
        }
    }

    pub(crate) const fn optional(members: &'static [&'static str]) -> Self {
        Self {
            members,
            required: false,
        }
    }
}

/// The built-in help option of every node.
pub(crate) static HELP_ARG: Arg = Arg {
    flags: &["-h", "--help"],
    dest: "help",
    action: Action::Help,
    nargs: Nargs::One,
    kind: Kind::Str,
    choices: None,
    default: Default::None,
    required: false,
    metavar: None,
    help: Some("Show this help and exit"),
    any_next: false,
};

/// The leaf `--json` (dest `json_leaf`, from the shared parent
/// parser, so it follows `-h/--help` in declaration order).
pub(crate) static JSON_LEAF_ARG: Arg =
    Arg::flag(&["--json"], "json_leaf").help("Print the result as JSON on stdout");

impl Arg {
    /// A required positional taking one `str` value.
    pub(crate) const fn positional(dest: &'static str) -> Self {
        Self {
            flags: &[],
            dest,
            action: Action::Store,
            nargs: Nargs::One,
            kind: Kind::Str,
            choices: None,
            default: Default::None,
            required: true,
            metavar: None,
            help: None,
            any_next: false,
        }
    }

    /// An optional option taking one `str` value.
    pub(crate) const fn option(flags: &'static [&'static str], dest: &'static str) -> Self {
        Self {
            flags,
            dest,
            action: Action::Store,
            nargs: Nargs::One,
            kind: Kind::Str,
            choices: None,
            default: Default::None,
            required: false,
            metavar: None,
            help: None,
            any_next: false,
        }
    }

    /// A `store_true` flag (default `False`).
    pub(crate) const fn flag(flags: &'static [&'static str], dest: &'static str) -> Self {
        Self {
            flags,
            dest,
            action: Action::StoreTrue,
            nargs: Nargs::One,
            kind: Kind::Str,
            choices: None,
            default: Default::False,
            required: false,
            metavar: None,
            help: None,
            any_next: false,
        }
    }

    pub(crate) const fn append(mut self) -> Self {
        self.action = Action::Append;
        self
    }

    /// The next token is this free-text value, regardless of its prefix.
    pub(crate) const fn any_next(mut self) -> Self {
        self.any_next = true;
        self
    }

    pub(crate) const fn int(mut self) -> Self {
        self.kind = Kind::Int;
        self
    }

    pub(crate) const fn float(mut self) -> Self {
        self.kind = Kind::Float;
        self
    }

    /// `nargs="?"`: a positional that may be absent.
    pub(crate) const fn optional(mut self) -> Self {
        self.nargs = Nargs::Optional;
        self.required = false;
        self
    }

    /// `nargs="+"`.
    pub(crate) const fn one_or_more(mut self) -> Self {
        self.nargs = Nargs::OneOrMore;
        self
    }

    pub(crate) const fn choices(mut self, choices: &'static [&'static str]) -> Self {
        self.choices = Some(choices);
        self
    }

    pub(crate) const fn default_str(mut self, value: &'static str) -> Self {
        self.default = Default::Str(value);
        self
    }

    pub(crate) const fn default_int(mut self, value: i64) -> Self {
        self.default = Default::Int(value);
        self
    }

    pub(crate) const fn default_float(mut self, value: f64) -> Self {
        self.default = Default::Float(value);
        self
    }

    pub(crate) const fn default_empty_list(mut self) -> Self {
        self.default = Default::EmptyList;
        self
    }

    pub(crate) const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub(crate) const fn metavar(mut self, metavar: &'static str) -> Self {
        self.metavar = Some(metavar);
        self
    }

    pub(crate) const fn help(mut self, help: &'static str) -> Self {
        self.help = Some(help);
        self
    }

    pub(crate) const fn version() -> Self {
        let mut arg = Self::flag(&["-V", "--version"], "version");
        arg.action = Action::Version;
        arg.help("Print the myxstream version and exit")
    }

    /// Whether this is a positional.
    pub(crate) const fn is_positional(&self) -> bool {
        self.flags.is_empty()
    }

    /// Whether the argument consumes a value (not a flag and not help).
    pub(crate) const fn takes_value(&self) -> bool {
        matches!(self.action, Action::Store | Action::Append)
    }

    /// The name used in error messages: the option
    /// strings joined by `/`, else the metavar, else the dest.
    pub(crate) fn display_name(&self) -> String {
        if self.flags.is_empty() {
            self.metavar.unwrap_or(self.dest).to_owned()
        } else {
            self.flags.join("/")
        }
    }
}

impl Node {
    /// A leaf with the trailing `--json`.
    pub(crate) const fn leaf(
        id: &'static str,
        word: &'static str,
        help: Option<&'static str>,
        args: &'static [Arg],
    ) -> Self {
        Self {
            id,
            word,
            help,
            description: None,
            help_details: None,
            examples: &[],
            args,
            exclusive: &[],
            sub: None,
        }
    }

    /// A group with a required subcommand positional `dest`.
    pub(crate) const fn group(
        id: &'static str,
        word: &'static str,
        help: Option<&'static str>,
        dest: &'static str,
        children: &'static [&'static Node],
    ) -> Self {
        Self {
            id,
            word,
            help,
            description: None,
            help_details: None,
            examples: &[],
            args: &[],
            exclusive: &[],
            sub: Some(Sub { dest, children }),
        }
    }

    /// Adds the options a group declares before its subcommand (root only).
    pub(crate) const fn with_args(mut self, args: &'static [Arg]) -> Self {
        self.args = args;
        self
    }

    /// Sets the description shown under usage.
    pub(crate) const fn described(mut self, description: &'static str) -> Self {
        self.description = Some(description);
        self
    }

    /// Adds a section to full help without changing the usage line.
    pub(crate) const fn with_help_details(mut self, render: fn() -> String) -> Self {
        self.help_details = Some(render);
        self
    }

    /// Sets the example command lines shown after the options.
    pub(crate) const fn examples(mut self, examples: &'static [&'static str]) -> Self {
        self.examples = examples;
        self
    }

    /// Declares the node's mutually exclusive groups.
    pub(crate) const fn exclusive(mut self, groups: &'static [Exclusive]) -> Self {
        self.exclusive = groups;
        self
    }

    /// Whether this node is a leaf (no subcommand).
    #[cfg_attr(not(test), expect(dead_code, reason = "used by tests and dev tooling"))]
    pub(crate) const fn is_leaf(&self) -> bool {
        self.sub.is_none()
    }

    /// The child named `word`.
    pub(crate) fn child(&self, word: &str) -> Option<&'static Node> {
        self.sub
            .as_ref()?
            .children
            .iter()
            .copied()
            .find(|child| child.word == word)
    }

    /// The arguments the parser adds before the declared ones: `-h/--help`,
    /// then a leaf's `--json`.
    pub(crate) fn implicit_args(&self) -> &'static [&'static Arg] {
        static HELP_ONLY: [&Arg; 1] = [&HELP_ARG];
        static HELP_AND_JSON: [&Arg; 2] = [&HELP_ARG, &JSON_LEAF_ARG];
        if self.sub.is_none() {
            &HELP_AND_JSON
        } else {
            &HELP_ONLY
        }
    }

    /// Every argument in parser order: help, the leaf
    /// `--json`, then the declared ones.
    pub(crate) fn all_args(&self) -> impl Iterator<Item = &'static Arg> + use<> {
        let implicit = self.implicit_args().iter().copied();
        let declared: &'static [Arg] = self.args;
        implicit.chain(declared.iter())
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "used by tests and dev tooling"))]
/// Visits every node, depth first in declaration order, with its path of
/// command words (empty for the root).
pub(crate) fn walk(mut visit: impl FnMut(&[&'static str], &'static Node)) {
    fn go(
        node: &'static Node,
        path: &mut Vec<&'static str>,
        visit: &mut dyn FnMut(&[&'static str], &'static Node),
    ) {
        visit(path, node);
        if let Some(sub) = &node.sub {
            for child in sub.children {
                path.push(child.word);
                go(child, path, visit);
                path.pop();
            }
        }
    }
    go(&ROOT, &mut Vec::new(), &mut visit);
}

#[cfg(test)]
mod tests;
