//! `XKeyIconLibrary`: the 640 × 600 key icon
//! library.
//!
//! Packs are hairline rows; an open pack shows a grid of tiles whose column
//! count follows the S / M / L tabs (14 / 10 / 7). A tile click only
//! selects; a double click, Return in the grid or Use icon applies; Escape
//! closes without a change.
//!
//! [`IconLibraryState`] is the app-owned session: the host data (packs,
//! icon rows, errors) and every rule of the library controller. The tiles'
//! previews arrive as untrusted PNG bytes (`deck.icon.list`'s `DataUri`);
//! they are decoded lazily, per visible row, and only through
//! [`myxstream_artwork::decode_untrusted`]: a grid reports
//! the rows that scrolled into view ([`IconLibraryEvent::NeedPreviews`])
//! and the app calls [`IconLibraryState::decode_previews`] (or runs the
//! same decode in a blocking task and hands back
//! [`IconLibraryState::insert_preview`]).

//! - `model` owns the session and preview loading.
//! - `view` builds the dialogue and draws the pack grids.

use std::sync::Arc;

use iced::widget::image::Handle;

use super::grid_step;
use crate::focus::FocusId;
use crate::om::DialogDismiss;

mod model;
mod view;

pub use self::model::IconLibraryState;
pub use self::view::XKeyIconLibrary;

// The library's geometry is Tier A layout: frozen. The tiles' and pack
// rows' look is the skin's (`PickerStyle::icon_tile`,
// `PickerStyle::pack_row`); the hairlines are the skin's divider.

/// `dialogWidth`, `dialogHeight`, `headerHeight`, `footerHeight`, each
/// region with its hairline.
pub const WIDTH: f32 = 640.0;
pub const HEIGHT: f32 = 600.0;
const HEADER: f32 = 89.0;
const FOOTER: f32 = 44.0;
/// Pack row, failure row and grid geometry.
const PACK_ROW: f32 = 40.0;
const FAILURE_ROW: f32 = 51.0;
const GRID_TOP: f32 = 12.0;
const GRID_SIDE: f32 = 16.0;
const GAP: f32 = 8.0;
/// The grid's hairline slot under its tiles: the `+ 1` of the grid's
/// height, the 1 px rule.
const RULE: f32 = 1.0;
/// Header, body and footer sit inside the 2 px accent edge
/// (`inset: accent ? 2 : 1`).
const INSET: f32 = 2.0;
/// The content's side inset (`x: 16`, `anchors.rightMargin: 16`).
const SIDE: f32 = 16.0;
/// The header: the title's top (`y: 14`), the search row 14 px
/// under the title row (`y: 47`), the context's gaps
/// (`anchors.leftMargin`/`rightMargin: 10`) and the search
/// field's gap to the size tabs (`sizeTabs.x - 8`).
const HEADER_TOP: f32 = 14.0;
const HEADER_ROW_GAP: f32 = 14.0;
const HEADER_GAP: f32 = 10.0;
const SEARCH_GAP: f32 = 8.0;
/// The empty-state text's side inset (`width: parent.width - 64`).
const EMPTY_SIDE: f32 = 32.0;
/// A pack row: the caret's width, the glyph's side
/// and the 8 px gaps between caret, glyph, name and Remove.
const CARET: f32 = 14.0;
const GLYPH: f32 = 14.0;
const ROW_GAP: f32 = 8.0;
/// The failure row's gap before Retry (`packRetry.x - 8`) and the
/// footer buttons' spacing (`spacing: 8`).
const BUTTON_GAP: f32 = 8.0;
/// The Remove confirmation: 420 × 150, its text 18 px in and
/// 16 px down (`x: 18; y: 16`), the message 14 px under the
/// title (`y: 46`), the buttons 18 px in and 16 px up.
const CONFIRM_WIDTH: f32 = 420.0;
const CONFIRM_HEIGHT: f32 = 150.0;
const CONFIRM_SIDE: f32 = 18.0;
const CONFIRM_TOP: f32 = 16.0;
const CONFIRM_SPACING: f32 = 14.0;

/// The scroller's iced id, for the app's `scroll_to` reveal tasks.
pub const SCROLLER_ID: &str = "iconLibraryScroller";

/// `sizeValue`: `"s" | "m" | "l"`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LibrarySize {
    Small,
    #[default]
    Medium,
    Large,
}

impl LibrarySize {
    /// The grid's column count.
    #[must_use]
    pub const fn columns(self) -> usize {
        match self {
            Self::Small => 14,
            Self::Medium => 10,
            Self::Large => 7,
        }
    }

    #[must_use]
    pub const fn value(self) -> &'static str {
        match self {
            Self::Small => "s",
            Self::Medium => "m",
            Self::Large => "l",
        }
    }

    #[must_use]
    pub fn from_value(value: &str) -> Option<Self> {
        match value {
            "s" => Some(Self::Small),
            "m" => Some(Self::Medium),
            "l" => Some(Self::Large),
            _ => None,
        }
    }
}

/// A pack's origin (`pack.source`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PackSource {
    Bundled,
    Imported,
}

/// One pack row from `deck.iconPack.list`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconPack {
    pub id: String,
    pub name: String,
    pub source: PackSource,
    pub icon_count: usize,
    /// Imported packs may be removed (`pack.removable`).
    pub removable: bool,
}

/// One icon row from `deck.icon.list {packId, includePreviews: true}`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconRow {
    pub name: String,
    pub tags: Vec<String>,
    /// The `asset:` reference applying it stores.
    pub reference: String,
    /// The preview's PNG bytes (`IconPreview::png()`); untrusted.
    pub preview: Option<Arc<[u8]>>,
    /// The preview's wire text (`IconPreview::to_wire()`, a `data:` URI),
    /// reported only as the tile image's semantic `source` so layout dumps
    /// compare with the captured dumps; never decoded here.
    pub source: Option<Arc<str>>,
}

/// A decoded preview: an image handle and its pixel size.
#[derive(Clone, Debug)]
pub struct Preview {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
}

/// A tile's preview: decoded, or refused by the decoder (drawn empty).
#[derive(Clone, Debug)]
pub enum PreviewSlot {
    Ready(Preview),
    Failed,
}

/// Decodes one untrusted preview through `myxstream-artwork` (its checks run
/// before any pixel buffer). `None` when it is refused.
#[must_use]
pub fn decode_preview(png: &[u8]) -> Option<Preview> {
    let raster = myxstream_artwork::decode_untrusted(png).ok()?.into_raster();
    let (width, height) = (raster.width(), raster.height());
    Some(Preview {
        handle: Handle::from_rgba(width, height, raster.into_rgba8()),
        width,
        height,
    })
}

/// Where a keyboard move asks the scroller to bring into view (`reveal`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RevealTarget {
    PackRow(String),
    /// A tile at a position of the pack's shown list.
    Tile(String, usize),
}

/// What the host does next (the library's signals).
#[derive(Clone, Debug, PartialEq)]
pub enum LibraryEffect {
    /// `packRequested`: `deck.icon.list {packId, includePreviews: true}`.
    RequestPack(String),
    /// `removeRequested` after the confirmation: `deck.iconPack.remove`.
    Remove(String),
    /// `installRequested`: the native pack picker.
    Install,
    /// `iconChosen(row)`: write the reference (RPC-SET after 350 ms) and
    /// close.
    Apply(IconRow),
    /// `sizeChosen`: the session size.
    Size(LibrarySize),
    Focus(FocusId),
    /// Escape or an outside click: close without a change.
    Close,
    /// Decode these untrusted previews off the UI thread: the app runs [`decode_preview`] for each in a blocking
    /// task (`tokio::task::spawn_blocking`) and hands every result back
    /// with [`IconLibraryState::insert_preview`], with this `generation`,
    /// even when the library has closed meanwhile: the decoded preview is
    /// kept for the next session (a stale generation is dropped there).
    DecodePreviews {
        pack: String,
        /// The pack's icon generation the bytes belong to; a result for an
        /// older generation (the pack reloaded meanwhile) is dropped.
        generation: u64,
        previews: Vec<(usize, Arc<[u8]>)>,
    },
}

/// Focus identities of the library's Tab stops (search →
/// S/M/L → pack rows and open grids (Remove, Retry) → Install → Use icon).
pub mod focus {
    use crate::focus::FocusId;

    #[must_use]
    pub fn search() -> FocusId {
        FocusId("icons.search".to_owned())
    }

    #[must_use]
    pub fn size() -> FocusId {
        FocusId("icons.size".to_owned())
    }

    #[must_use]
    pub fn pack(id: &str) -> FocusId {
        FocusId(format!("icons.pack.{id}"))
    }

    #[must_use]
    pub fn remove(id: &str) -> FocusId {
        FocusId(format!("icons.remove.{id}"))
    }

    #[must_use]
    pub fn retry(id: &str) -> FocusId {
        FocusId(format!("icons.retry.{id}"))
    }

    #[must_use]
    pub fn grid(id: &str) -> FocusId {
        FocusId(format!("icons.grid.{id}"))
    }

    /// A tile's identity: an anchor for assistive technology only
    /// ([`super::IconLibraryState::tile_activation`]). The tile
    /// node offers press but not focus (`actions.focus == false`), so the
    /// Tab chain, which collects only nodes that offer focus, skips it: the
    /// open grid ([`grid`]) is the pack's single Tab stop.
    #[must_use]
    pub fn tile(id: &str, index: usize) -> FocusId {
        FocusId(format!("{TILE_PREFIX}{index}.{id}"))
    }

    /// The prefix of [`tile`] identities.
    pub(super) const TILE_PREFIX: &str = "icons.tile.";

    #[must_use]
    pub fn install() -> FocusId {
        FocusId("icons.install".to_owned())
    }

    #[must_use]
    pub fn use_icon() -> FocusId {
        FocusId("icons.use".to_owned())
    }

    #[must_use]
    pub fn confirm_cancel() -> FocusId {
        FocusId("icons.confirm.cancel".to_owned())
    }

    #[must_use]
    pub fn confirm_remove() -> FocusId {
        FocusId("icons.confirm.remove".to_owned())
    }
}

/// What the library publishes.
#[derive(Clone, Debug, PartialEq)]
pub enum IconLibraryEvent {
    Search(String),
    /// Return in the search field (`focusFirstMatch`).
    SearchSubmit,
    Size(String),
    /// A pack row click or Return/Space.
    TogglePack(String),
    /// → / ← on a pack row.
    OpenPack(String, bool),
    /// Remove (click, Return/Space) or Delete on an imported pack row.
    AskRemove(String),
    ConfirmRemove,
    CancelRemove,
    Retry(String),
    /// A tile click: select it.
    Select(String, usize),
    /// A tile double click: select and apply.
    Activate(String, usize),
    /// Arrows in a focused grid, by tiles.
    GridMove(String, isize),
    /// Return/Enter in a focused grid.
    GridApply,
    UseIcon,
    Install,
    Dismiss(DialogDismiss),
    ConfirmDismiss(DialogDismiss),
    Focus(FocusId),
    /// These tiles of a pack are in view without a preview.
    NeedPreviews(String, Vec<usize>),
}

#[expect(clippy::cast_precision_loss, reason = "row and column counts are tiny")]
const fn count(value: usize) -> f32 {
    value as f32
}

/// The share of a square tile's side a square preview keeps clear on every
/// side. The sound library insets its glyphs by the same share.
pub(super) const PREVIEW_MARGIN: f32 = 0.15;

/// The air a square preview keeps on every side of a tile `side` px wide.
pub(super) fn square_preview_inset(side: f32) -> f32 {
    (side * PREVIEW_MARGIN).round()
}
