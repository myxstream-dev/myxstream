//! Audio Desk widgets.
//!
//! Each widget reads its look only through `&Skin`: colours from its roles,
//! decoration (lanes, grooves, cell and chip strokes, outlines, tile frames)
//! from the [`AudioStyle`] style functions; layout values
//! stay frozen. Interaction state that the application must own (focus,
//! selection, scroll offsets, pending values) arrives as plain inputs; every
//! gesture leaves as a typed event the screen maps into its `Message`.

pub mod channel_icon;
pub mod ducking;
pub mod effect_graph;
mod effect_graph_accessibility;
pub mod effect_reorder;
mod enhanced_effect;
pub mod fader;
pub mod icon_picker;
pub mod loudness;
pub mod matrix;
pub mod meter;
mod scope;
pub mod support;
pub mod swatch;

// The family's style sub-trait and its skins
// (`crate::style` re-exports the trait).
mod omarchy_style;
pub(crate) mod style;
#[cfg(any(test, feature = "test-support"))]
mod test_skin_style;
pub(crate) mod tone;

pub use channel_icon::{ChannelIconSpec, IconActivated, XChannelIcon};
pub use ducking::DuckingGrBar;
pub use effect_graph::{
    GraphEvent, GraphKind, GraphValues, ParameterEdit, SignalHistory, XEffectGraph,
};
pub use effect_reorder::EffectReorderHandle;
pub use enhanced_effect::MatrixEffect;
pub use fader::{FaderEvent, FaderGeometry, XFaderRow};
pub use icon_picker::{
    DoubleClickClock, IconGridEvent, IconPickerGrid, IconPickerState, PickerKey, PickerOutcome,
};
pub use loudness::{LoudnessBars, LoudnessReadings};
pub use matrix::{
    FaderValue, MatrixCellValue, MatrixCursor, MatrixEvent, MatrixGeometry, MatrixIds, MatrixInput,
    MatrixOutput, MatrixScroll, MatrixTarget, XMatrix, XMatrixCell,
};
pub use meter::{
    GainReductionBallistics, MeterBallistics, MeterBands, MeterDisplay, MeterPacket,
    XGainReductionMeter, XMeter, meter_scale, unit_db,
};
pub use scope::{SCOPE_FEED_CAPACITY, ScopeEntry, ScopeFeed};
pub use style::{
    AudioStyle, ChannelIconState, ChannelIconStyle, DuckingStyle, EffectGraphStyle, FaderState,
    FaderStyle, IconTileState, IconTileStyle, LoudnessStyle, MatrixCellState, MatrixCellStyle,
    MatrixHeaderStyle, MeterStyle, SwatchState, SwatchStyle,
};
pub use swatch::{CHANNEL_COLOURS, SwatchEvent, XSwatchRow};

#[cfg(test)]
pub(crate) mod test_util;

#[cfg(test)]
mod palette_tests;
