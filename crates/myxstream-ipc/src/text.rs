//! Fixed English error messages.
//!
//! Every `message` on the wire is one of these texts. No handler builds a
//! message string, and no text interpolates a value: values travel in
//! `error.data` only.
//!
//! The texts are grouped into one leaf enum per wire. The core set is
//! [`CoreText`]; `AudioText` is audiod's, `DeckText` is deckd's, `PluginText`
//! is deckd's plugin methods' and `HelperText` is the inspector helper
//! channel's, each defined with the `fixed_text_set!` macro in its own DTO
//! module and wrapped by one [`FixedText`] variant. A DTO module fills its
//! own set in its own file; this file changes only when a wire is added.
//!
//! The built-in action validator supplies the only open set of error texts.
//! The texts belong to `myxstream-actions-builtin`,
//! which this crate cannot depend on. They are
//! [`crate::dto::deck::ValidatorText`]s: `&'static str` texts checked by its
//! only constructor, so no handler builds one at run time. They are not in
//! [`FixedText::all`]; a client receives them as unknown texts.
//!
//! A text is a plain sentence ([`is_plain_sentence`]): it starts
//! with a capital letter or with the product name [`PRODUCT_NAME`].

/// Defines one leaf enum of fixed texts with its `as_str` table and the list
/// of every variant.
macro_rules! fixed_text_set {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident => $text:literal, )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        $vis enum $name {
            $( $(#[$variant_meta])* $variant, )*
        }

        impl $name {
            /// Every text of this set, in declaration order.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The exact wire text.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $text, )*
                }
            }
        }
    };
}

pub(crate) use fixed_text_set;

fixed_text_set! {
    /// The core default texts.
    pub enum CoreText {
        /// `-32700 parse_error`.
        InvalidJson => "Invalid JSON.",
        /// `-32600 invalid_request`.
        InvalidRequest => "Invalid request.",
        /// `-32600 limit_exceeded`: an inbound frame over the limit.
        RequestTooLarge => "The request exceeds the frame size limit.",
        /// `-32601 method_not_found`.
        MethodNotFound => "Method not found.",
        /// `-32602 invalid_params`.
        InvalidParameter => "Invalid parameter.",
        /// `-32603 internal`.
        Internal => "Internal error.",
        /// `-32603 limit_exceeded`: an encoded reply over the limit.
        ReplyTooLarge => "The reply exceeds the frame size limit.",
    }
}

/// One fixed wire message.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum FixedText {
    /// A core text.
    Core(CoreText),
    /// An audiod per-site text.
    Audio(crate::dto::audio::AudioText),
    /// A deckd per-site text.
    Deck(crate::dto::deck::DeckText),
    /// A deckd plugin per-site text.
    Plugin(crate::dto::plugin::PluginText),
    /// A built-in action validator text for an action-settings error.
    Validator(crate::dto::deck::ValidatorText),
    /// An inspector helper per-site text.
    Helper(crate::dto::inspector_channel::HelperText),
}

impl FixedText {
    /// The exact wire text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core(text) => text.as_str(),
            Self::Audio(text) => text.as_str(),
            Self::Deck(text) => text.as_str(),
            Self::Plugin(text) => text.as_str(),
            Self::Validator(text) => text.as_str(),
            Self::Helper(text) => text.as_str(),
        }
    }

    /// Every fixed text of every closed set (validator texts are open and
    /// not listed).
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        let audio = crate::dto::audio::AudioText::ALL.iter().copied();
        let deck = crate::dto::deck::DeckText::ALL.iter().copied();
        let plugin = crate::dto::plugin::PluginText::ALL.iter().copied();
        let helper = crate::dto::inspector_channel::HelperText::ALL
            .iter()
            .copied();
        CoreText::ALL
            .iter()
            .copied()
            .map(Self::Core)
            .chain(audio.map(Self::Audio))
            .chain(deck.map(Self::Deck))
            .chain(plugin.map(Self::Plugin))
            .chain(helper.map(Self::Helper))
    }

    /// The fixed text whose wire form is exactly `text`.
    pub(crate) fn from_wire(text: &str) -> Option<Self> {
        Self::all().find(|candidate| candidate.as_str() == text)
    }
}

impl From<CoreText> for FixedText {
    fn from(text: CoreText) -> Self {
        Self::Core(text)
    }
}

impl From<crate::dto::audio::AudioText> for FixedText {
    fn from(text: crate::dto::audio::AudioText) -> Self {
        Self::Audio(text)
    }
}

impl From<crate::dto::deck::DeckText> for FixedText {
    fn from(text: crate::dto::deck::DeckText) -> Self {
        Self::Deck(text)
    }
}

impl From<crate::dto::plugin::PluginText> for FixedText {
    fn from(text: crate::dto::plugin::PluginText) -> Self {
        Self::Plugin(text)
    }
}

impl From<crate::dto::inspector_channel::HelperText> for FixedText {
    fn from(text: crate::dto::inspector_channel::HelperText) -> Self {
        Self::Helper(text)
    }
}

impl From<crate::dto::deck::ValidatorText> for FixedText {
    fn from(text: crate::dto::deck::ValidatorText) -> Self {
        Self::Validator(text)
    }
}

/// The product name, the one word a fixed text may start with in lower case.
pub(crate) const PRODUCT_NAME: &str = "myXstream";

/// Whether `text` is a plain sentence: one line of at most 256
/// characters without control characters, trimmed, ending with a period,
/// and starting with a capital letter or with the word [`PRODUCT_NAME`].
pub(crate) fn is_plain_sentence(text: &str) -> bool {
    let starts_well = match text.strip_prefix(PRODUCT_NAME) {
        Some(rest) => !rest.chars().next().is_some_and(char::is_alphanumeric),
        None => text.chars().next().is_some_and(char::is_uppercase),
    };
    starts_well
        && text.chars().count() <= 256
        && !text.chars().any(char::is_control)
        && text.ends_with('.')
        && text.trim() == text
}

impl std::fmt::Display for FixedText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests;
