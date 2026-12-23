//! Shared native widgets for the myXstream GUI.
//!
//! The core every widget and screen builds on: the semantic tree
//! ([`semantics`]), the skin handle and token-driven theme ([`theme`]), the
//! style-function framework ([`style`]) with the product skin's module,
//! text metrics
//! ([`text`]), icon handles ([`icons`]), the app-owned drag and focus value
//! types ([`drag`], [`focus`]) and tween helpers ([`anim`]).
//!
//! Nothing here uses iced's shader widget: both renderers must draw every
//! widget.

pub mod anim;
pub mod drag;
pub mod focus;
pub mod icons;
pub mod omarchy;
pub mod semantics;
pub mod style;
pub mod text;
pub mod theme;
pub mod value;

pub mod audio;
pub mod deck;
pub mod fields;
pub mod om;
pub mod pickers;

#[cfg(test)]
mod bench_support;
#[cfg(test)]
mod bench_support_tests;
#[cfg(test)]
mod fidelity;
#[cfg(test)]
mod font_fallback_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod test_skin;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

// `bench_support.rs` is shared with the benches, which reach this crate by
// name; the unit tests compile it under the same name.
#[cfg(test)]
extern crate self as myxstream_widgets;

#[cfg(test)]
mod source_policy_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::RENDER_TEST_LOCK;
