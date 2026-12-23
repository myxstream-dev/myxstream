//! Normalisation for external display text admitted to deckd DTOs.

use myxstream_ipc::types::{ExternalText, is_forbidden_external};

/// Applies replacement, trimming and character truncation.
pub(crate) fn normalise_external<const MAX_CHARS: usize>(
    value: &str,
    fallback: &str,
) -> Option<ExternalText<MAX_CHARS>> {
    let replaced = value
        .chars()
        .map(|character| {
            if is_forbidden_external(character) {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect::<String>();
    let mut text = replaced.trim().chars().take(MAX_CHARS).collect::<String>();
    text.truncate(text.trim_end().len());
    if text.is_empty() {
        fallback.clone_into(&mut text);
    }
    ExternalText::new(text)
        .ok()
        .or_else(|| ExternalText::new(fallback).ok())
}
