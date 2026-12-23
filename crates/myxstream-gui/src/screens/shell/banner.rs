//! The store-failure banner.
//!
//! The problem list is the projection [`crate::vm::store_problems`];
//! this module turns its first entry into the banner text and lays the
//! strip out. The banner is not dismissable, adds no button and no
//! setting, and lasts exactly as long as the list is non-empty.

use iced::widget::container;
use iced::{Element, Length};
use myxstream_ipc::client::{quote_path_for_command, sanitise_for_display};
use myxstream_ipc::types::{StoreFailure, StoreName, StoreState, StoreStatus};
use myxstream_widgets::om::OmSelectableText;
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::ChipKind;
use myxstream_widgets::text::Wrap;

use super::{Message, chip};
use crate::app::ViewCtx;
use crate::model::audio::AudioModel;
use crate::model::deck::DeckModel;
use crate::vm::{self, LinksConnected, StoreProblem};

/// What the banner shows: the full text, and the first entry it names (the
/// live region speaks again only when that changes).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Banner {
    /// The first entry's text, then ` +N more` when `N > 0`.
    pub text: String,
    /// The first entry's own text (without `+N more`).
    pub first: String,
    /// `failed` (destructive bar) or `durability_uncertain` (warning bar).
    pub failed: bool,
}

/// The banner of the connected daemons' problems, or `None` when every
/// store a connected daemon reports is `armed`.
#[must_use]
pub fn banner(ctx: &ViewCtx<'_>) -> Option<Banner> {
    let connected = LinksConnected {
        audio: ctx.audio_connected,
        deck: ctx.deck.model().is_connected(),
    };
    from_models(ctx.audio.model(), ctx.deck.model(), connected)
}

/// [`banner`] over the two mirrors and their links' state.
#[must_use]
pub fn from_models(
    audio: &AudioModel,
    deck: &DeckModel,
    connected: LinksConnected,
) -> Option<Banner> {
    let problems = vm::store_problems(audio, deck, connected);
    banner_for(&problems, vm::more_store_problems(deck, connected))
}

/// [`banner`] over an already projected list: `N` = the entries after the
/// first plus deckd's `moreStoreProblems`.
#[must_use]
pub fn banner_for(problems: &[StoreProblem], more: u64) -> Option<Banner> {
    let first = problems.first()?;
    let after = u64::try_from(problems.len().saturating_sub(1)).unwrap_or(u64::MAX);
    let count = after.saturating_add(more);
    let first_text = entry_text(&first.status);
    let text = if count > 0 {
        format!("{first_text} +{count} more")
    } else {
        first_text.clone() // clone: the full text and the first entry are kept apart.
    };
    Some(Banner {
        text,
        first: first_text,
        failed: first.status.state() == StoreState::Failed,
    })
}

/// One entry's text.
#[must_use]
pub fn entry_text(status: &StoreStatus) -> String {
    let path = shown(status.path());
    if status.store() == StoreName::DeckdPresentation {
        return match status.state() {
            StoreState::Failed => {
                let reason = status.reason().map_or("read error", reason_words);
                format!(
                    "The deck's copy of Reduce motion could not be read ({reason}). The deck follows the app's setting while the app is open."
                )
            }
            StoreState::DurabilityUncertain | StoreState::Armed => String::from(
                "The deck's copy of Reduce motion may not have been saved. The deck follows the app's setting while the app is open.",
            ),
        };
    }
    match status.state() {
        StoreState::DurabilityUncertain | StoreState::Armed => {
            format!("Settings may not have been saved to {path}. Run myxstream config check.")
        }
        StoreState::Failed => {
            let reason = status.reason().map_or("read error", reason_words);
            if status.reason() == Some(StoreFailure::Conflict) {
                return format!(
                    "Settings changed outside their owner in {path}. Changes are not being saved. Review the file, then restart myXstream."
                );
            }
            if store_level(status) {
                format!(
                    "Settings in {path} could not be loaded ({reason}). Changes are not being saved. Run myxstream config check."
                )
            } else {
                format!(
                    "Settings could not be loaded from {path} ({reason}). Changes are not being saved. Run myxstream config check, then myxstream config restore-backup {}.",
                    quoted(status.path())
                )
            }
        }
    }
}

/// A store-level failure of a store whose restore names an item
/// (`device_settings`, `plugin_settings` with a null `itemId`): `<path>` is
/// the store's directory and no single file can be restored.
fn store_level(status: &StoreStatus) -> bool {
    myxstream_core::roots::inventory::Store::from(status.store()).takes_item()
        && status.item_id().is_none()
}

/// The `reason` enum as plain words.
#[must_use]
pub const fn reason_words(reason: StoreFailure) -> &'static str {
    match reason {
        StoreFailure::Syntax => "invalid syntax",
        StoreFailure::Version => "unsupported version",
        StoreFailure::Size => "file too large",
        StoreFailure::Bounds => "value out of range",
        StoreFailure::Identity => "identity mismatch",
        StoreFailure::Reference => "broken reference",
        StoreFailure::Permissions => "permissions",
        StoreFailure::Ownership => "wrong owner",
        StoreFailure::Io => "read error",
        StoreFailure::Conflict => "file changed",
        StoreFailure::RecoveryNeeded => "recovery needed",
    }
}

/// A path as human output shows it: sanitised, so a
/// daemon-supplied path cannot carry controls or bidirectional overrides
/// into the window.
fn shown(path: &str) -> String {
    sanitise_for_display(path).into_owned()
}

/// A path inside a suggested command, quoted exactly as the command
/// line quotes one: the shared rule
/// ([`quote_path_for_command`]).
#[must_use]
pub fn quoted(path: &str) -> String {
    quote_path_for_command(path)
}

/// The strip: a leading bar in the severity role, the text on the
/// `warningSurface`, full width.
///
#[must_use]
pub fn view<'a>(ctx: &ViewCtx<'a>, banner: Banner) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    // `destructive` for `failed`, the warning role otherwise.
    let severity = if banner.failed {
        roles.destructive
    } else {
        roles.yellow
    };
    let text = OmSelectableText::new(banner.text.clone(), skin) // clone: the node's name repeats the text.
        .wrap(Wrap::Word)
        .width(Length::Fill)
        .object_name("storeBannerText");
    let strip = chip(
        container(text)
            .width(Length::Fill)
            .padding([skin.metrics().space(6.0), skin.metrics().space(10.0)]),
        ChipKind::Banner(severity),
        skin,
    );
    let mut semantics = Semantics::new("XStoreBanner", Role::Generic);
    semantics.object_name = Some("storeBanner".to_owned());
    // Accessibility: a live status region whose name is the full
    // text; the app's live region speaks it (`Shell::links_changed`).
    semantics.name = Some(banner.text);
    SemanticWidget::new(semantics, container(strip).width(Length::Fill)).into()
}
