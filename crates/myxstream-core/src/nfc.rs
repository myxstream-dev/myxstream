//! Unicode Normalization Form C check (UAX #15) on frozen Unicode 16.0.0
//! data, for the safe relative path and the wire `SafeRelPath`.
//!
//! The check runs the UAX #15 quick check first; only a `Maybe` answer (a
//! scalar that can compose with what precedes it) pays for a full
//! decomposition, canonical reordering and recomposition.

#[path = "nfc/unicode_nfc_tables.rs"]
mod tables;

use std::cmp::Ordering;

use tables::{COMBINING_CLASSES, COMPOSITIONS, DECOMPOSITIONS, QUICK_CHECK_MAYBE, QUICK_CHECK_NO};

/// The Unicode version of the tables.
pub const UNICODE_VERSION: &str = "16.0.0";

/// Whether `text` is in Normalization Form C (UAX #15) under Unicode 16.0.0.
#[must_use]
pub fn is_nfc(text: &str) -> bool {
    match quick_check(text) {
        QuickCheck::Yes => true,
        QuickCheck::No => false,
        QuickCheck::Maybe => normalize(text).into_iter().eq(text.chars()),
    }
}

/// The UAX #15 quick-check answer for a whole string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QuickCheck {
    Yes,
    No,
    Maybe,
}

/// Every scalar below U+0300 has combining class 0 and `NFC_Quick_Check =
/// Yes` (a unit test checks the tables).
const FIRST_LISTED: char = '\u{0300}';

fn quick_check(text: &str) -> QuickCheck {
    let mut last_class = 0;
    let mut result = QuickCheck::Yes;
    for character in text.chars() {
        if character < FIRST_LISTED {
            last_class = 0;
            continue;
        }
        let class = combining_class(character);
        if class != 0 && last_class > class {
            return QuickCheck::No;
        }
        if in_ranges(QUICK_CHECK_NO, character) {
            return QuickCheck::No;
        }
        if in_ranges(QUICK_CHECK_MAYBE, character) {
            result = QuickCheck::Maybe;
        }
        last_class = class;
    }
    result
}

fn range_order(start: char, end: char, character: char) -> Ordering {
    if end < character {
        Ordering::Less
    } else if start > character {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn in_ranges(ranges: &[(char, char)], character: char) -> bool {
    ranges
        .binary_search_by(|&(start, end)| range_order(start, end, character))
        .is_ok()
}

/// The canonical combining class of `character`.
fn combining_class(character: char) -> u8 {
    if character < FIRST_LISTED {
        return 0;
    }
    COMBINING_CLASSES
        .binary_search_by(|&(start, end, _)| range_order(start, end, character))
        .ok()
        .and_then(|index| COMBINING_CLASSES.get(index))
        .map_or(0, |&(_, _, class)| class)
}

// Hangul syllable arithmetic (UAX #15 §16, Unicode §3.12).
const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

/// The full canonical decomposition of `character`, appended to `out`.
fn decompose_into(character: char, out: &mut Vec<char>) {
    let scalar = u32::from(character);
    if let Some(index) = scalar.checked_sub(S_BASE).filter(|index| *index < S_COUNT) {
        let jamo = [
            Some(L_BASE + index / N_COUNT),
            Some(V_BASE + (index % N_COUNT) / T_COUNT),
            (index % T_COUNT != 0).then_some(T_BASE + index % T_COUNT),
        ];
        out.extend(jamo.into_iter().flatten().filter_map(char::from_u32));
        return;
    }
    let mapping = DECOMPOSITIONS
        .binary_search_by_key(&character, |&(source, ..)| source)
        .ok()
        .and_then(|index| DECOMPOSITIONS.get(index));
    match mapping {
        Some(&(_, first, second)) => {
            decompose_into(first, out);
            if let Some(second) = second {
                decompose_into(second, out);
            }
        }
        None => out.push(character),
    }
}

/// The primary composite of `first` followed by `second`, if any.
fn compose_pair(first: char, second: char) -> Option<char> {
    let (first_scalar, second_scalar) = (u32::from(first), u32::from(second));
    let l_index = first_scalar
        .checked_sub(L_BASE)
        .filter(|index| *index < L_COUNT);
    let v_index = second_scalar
        .checked_sub(V_BASE)
        .filter(|index| *index < V_COUNT);
    if let (Some(l_index), Some(v_index)) = (l_index, v_index) {
        return char::from_u32(S_BASE + (l_index * V_COUNT + v_index) * T_COUNT);
    }
    let s_index = first_scalar
        .checked_sub(S_BASE)
        .filter(|index| *index < S_COUNT);
    let t_index = second_scalar
        .checked_sub(T_BASE)
        .filter(|index| (1..T_COUNT).contains(index));
    if let (Some(s_index), Some(t_index)) = (s_index, t_index) {
        return (s_index % T_COUNT == 0)
            .then(|| char::from_u32(first_scalar + t_index))
            .flatten();
    }
    COMPOSITIONS
        .binary_search_by_key(&(first, second), |&(pair, _)| pair)
        .ok()
        .and_then(|index| COMPOSITIONS.get(index))
        .map(|&(_, composite)| composite)
}

/// NFC of `text`: full canonical decomposition, canonical ordering, then
/// canonical composition (UAX #15 §3).
fn normalize(text: &str) -> Vec<char> {
    let mut decomposed = Vec::with_capacity(text.len());
    for character in text.chars() {
        decompose_into(character, &mut decomposed);
    }
    let mut classified: Vec<(char, u8)> = decomposed
        .into_iter()
        .map(|character| (character, combining_class(character)))
        .collect();
    // Canonical ordering: a stable sort of every run of non-starters.
    for run in classified.split_mut(|&(_, class)| class == 0) {
        run.sort_by_key(|&(_, class)| class);
    }
    let mut composed: Vec<char> = Vec::with_capacity(classified.len());
    let mut starter: Option<usize> = None;
    let mut last_class = 0;
    for (character, class) in classified {
        if let Some(index) = starter {
            // Nothing between the starter and `character`, or the last
            // character kept is a non-starter of a lower class: not blocked.
            let adjacent = composed.len() == index.saturating_add(1);
            if adjacent || (last_class != 0 && last_class < class) {
                let composite = composed
                    .get(index)
                    .and_then(|&first| compose_pair(first, character));
                if let (Some(composite), Some(slot)) = (composite, composed.get_mut(index)) {
                    *slot = composite;
                    continue;
                }
            }
        }
        if class == 0 {
            starter = Some(composed.len());
        }
        last_class = class;
        composed.push(character);
    }
    composed
}

#[cfg(test)]
mod tests;
