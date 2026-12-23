//! Matches positional arguments against classified command-line tokens.
//!
//! Each pattern matches from the first token. Repeated atoms consume the
//! longest available run first and backtrack when later atoms cannot match.

/// One token class of the classified command line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Token {
    /// `O`: an option string (known or unknown).
    Option,
    /// `A`: an argument.
    Argument,
    /// `-`: the first `--`.
    DoubleDash,
}

/// The positional pattern shapes of this tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Positional {
    /// `nargs=None`: `-*A-*`.
    One,
    /// `nargs='?'`: `-*A?-*`.
    Optional,
    /// `nargs='+'`: `-*A[A-]*`.
    OneOrMore,
    /// `nargs=PARSER` (a subcommand): `-*A[-AO]*`.
    Parser,
}

#[derive(Clone, Copy, Debug)]
enum Atom {
    /// `-*`
    Dashes,
    /// `A`
    One,
    /// `A?`
    MaybeOne,
    /// `[A-]*`
    ArgsOrDashes,
    /// `[-AO]*`
    Anything,
}

impl Positional {
    const fn atoms(self) -> &'static [Atom] {
        match self {
            Self::One => &[Atom::Dashes, Atom::One, Atom::Dashes],
            Self::Optional => &[Atom::Dashes, Atom::MaybeOne, Atom::Dashes],
            Self::OneOrMore => &[Atom::Dashes, Atom::One, Atom::ArgsOrDashes],
            Self::Parser => &[Atom::Dashes, Atom::One, Atom::Anything],
        }
    }
}

const fn admits(atom: Atom, token: Token) -> bool {
    match atom {
        Atom::Dashes => matches!(token, Token::DoubleDash),
        Atom::One | Atom::MaybeOne => matches!(token, Token::Argument),
        Atom::ArgsOrDashes => matches!(token, Token::Argument | Token::DoubleDash),
        Atom::Anything => true,
    }
}

/// Matches the concatenated patterns of `shapes` at the start of `tokens`:
/// the length each pattern's group consumed, or `None`.
fn match_all(shapes: &[Positional], tokens: &[Token]) -> Option<Vec<usize>> {
    let atoms: Vec<(usize, Atom)> = shapes
        .iter()
        .enumerate()
        .flat_map(|(group, shape)| shape.atoms().iter().map(move |atom| (group, *atom)))
        .collect();
    let mut lengths = vec![0; shapes.len()];
    step(&atoms, tokens, 0, 0, &mut lengths).then_some(lengths)
}

/// Backtracking matcher: atom `index` at token position `position`.
fn step(
    atoms: &[(usize, Atom)],
    tokens: &[Token],
    index: usize,
    position: usize,
    lengths: &mut [usize],
) -> bool {
    let Some((group, atom)) = atoms.get(index).copied() else {
        return true;
    };
    let available = tokens
        .get(position..)
        .unwrap_or_default()
        .iter()
        .take_while(|token| admits(atom, **token))
        .count();
    let (most, least) = match atom {
        Atom::One => (1, 1),
        Atom::MaybeOne => (available.min(1), 0),
        Atom::Dashes | Atom::ArgsOrDashes | Atom::Anything => (available, 0),
    };
    if most > available {
        return false;
    }
    // Try the longest count first.
    for count in (least..=most).rev() {
        if let Some(slot) = lengths.get_mut(group) {
            *slot += count;
        }
        if step(atoms, tokens, index + 1, position + count, lengths) {
            return true;
        }
        if let Some(slot) = lengths.get_mut(group) {
            *slot -= count;
        }
    }
    false
}

/// Match as many leading positionals as
/// possible; when the match stops right before an option, drop trailing
/// zero-length matches so those positionals can match after it.
pub(super) fn match_partial(shapes: &[Positional], tokens: &[Token]) -> Vec<usize> {
    for count in (1..=shapes.len()).rev() {
        let Some(slice) = shapes.get(..count) else {
            continue;
        };
        if let Some(mut lengths) = match_all(slice, tokens) {
            let end: usize = lengths.iter().sum();
            if tokens.get(end) == Some(&Token::Option) {
                while lengths.last() == Some(&0) {
                    lengths.pop();
                }
            }
            return lengths;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
