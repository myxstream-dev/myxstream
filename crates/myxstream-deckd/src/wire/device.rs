//! Stored device preferences ↔ their effective reply DTO.

use std::borrow::Cow;

use myxstream_deck_model::codec::deck_state::Device;
use myxstream_deck_model::codec::device_settings as stored;
use myxstream_deck_model::codec::values::{Fit as StoredFit, Name as StoredName, ThemeToken};
use myxstream_ipc::dto::deck::device as wire;
use myxstream_ipc::dto::deck::values::{Fit as WireFit, SaverPreset, SleepPreset};
use myxstream_ipc::error::Reason;
use myxstream_ipc::types::{Int, Name};

use crate::error::DeckError;

use super::{ConversionError, wire_invariant};

fn fail(path: &'static str) -> ConversionError {
    ConversionError::at(path)
}

const fn fit(value: StoredFit) -> WireFit {
    match value {
        StoredFit::Fit => WireFit::Fit,
        StoredFit::Fill => WireFit::Fill,
        StoredFit::Stretch => WireFit::Stretch,
        StoredFit::Tile => WireFit::Tile,
        StoredFit::Center => WireFit::Center,
    }
}

const fn stored_fit(value: WireFit) -> StoredFit {
    match value {
        WireFit::Fit => StoredFit::Fit,
        WireFit::Fill => StoredFit::Fill,
        WireFit::Stretch => StoredFit::Stretch,
        WireFit::Tile => StoredFit::Tile,
        WireFit::Center => StoredFit::Center,
    }
}

const fn source(value: stored::ScreensaverSource) -> wire::ScreensaverSource {
    match value {
        stored::ScreensaverSource::Branding => wire::ScreensaverSource::Branding,
        stored::ScreensaverSource::Theme => wire::ScreensaverSource::Theme,
        stored::ScreensaverSource::CustomImage => wire::ScreensaverSource::CustomImage,
    }
}

const fn stored_source(value: wire::ScreensaverSource) -> stored::ScreensaverSource {
    match value {
        wire::ScreensaverSource::Branding => stored::ScreensaverSource::Branding,
        wire::ScreensaverSource::Theme => stored::ScreensaverSource::Theme,
        wire::ScreensaverSource::CustomImage => stored::ScreensaverSource::CustomImage,
    }
}

const fn placement(value: stored::VirtualPlacement) -> wire::VirtualPlacement {
    match value {
        stored::VirtualPlacement::Floating => wire::VirtualPlacement::Floating,
        stored::VirtualPlacement::Docked => wire::VirtualPlacement::Docked,
    }
}

const fn stored_placement(value: wire::VirtualPlacement) -> stored::VirtualPlacement {
    match value {
        wire::VirtualPlacement::Floating => stored::VirtualPlacement::Floating,
        wire::VirtualPlacement::Docked => stored::VirtualPlacement::Docked,
    }
}

const fn edge(value: stored::VirtualEdge) -> wire::VirtualEdge {
    match value {
        stored::VirtualEdge::Top => wire::VirtualEdge::Top,
        stored::VirtualEdge::Bottom => wire::VirtualEdge::Bottom,
        stored::VirtualEdge::Left => wire::VirtualEdge::Left,
        stored::VirtualEdge::Right => wire::VirtualEdge::Right,
    }
}

const fn stored_edge(value: wire::VirtualEdge) -> stored::VirtualEdge {
    match value {
        wire::VirtualEdge::Top => stored::VirtualEdge::Top,
        wire::VirtualEdge::Bottom => stored::VirtualEdge::Bottom,
        wire::VirtualEdge::Left => stored::VirtualEdge::Left,
        wire::VirtualEdge::Right => stored::VirtualEdge::Right,
    }
}

fn theme(
    site: &'static str,
    field: &'static str,
    value: &ThemeToken,
) -> Result<myxstream_ipc::dto::deck::values::ThemeToken, DeckError> {
    myxstream_ipc::dto::deck::values::ThemeToken::new(value.as_str())
        .map_err(|error| wire_invariant(site, field, error.reason(), Some(value.as_str().len())))
}

fn stored_theme(
    value: &myxstream_ipc::dto::deck::values::ThemeToken,
) -> Result<ThemeToken, ConversionError> {
    ThemeToken::new(value.as_str()).ok_or_else(|| fail("screensaver.theme"))
}

/// A device's reported `model`: its descriptor name,
/// "Virtual deck C × R" for a virtual grid, "Virtual ‹descriptor name›" for
/// a model-shaped virtual deck, or "Unsupported Stream Deck". A deck with
/// no stored name shows its model as its name.
pub(crate) fn device_model(record: &Device) -> Cow<'static, str> {
    let descriptor = record
        .descriptor_id
        .registry()
        .map_or("Unsupported Stream Deck", |value| value.name);
    if let Some((columns, rows)) = record.descriptor_id.virtual_grid() {
        Cow::Owned(format!("Virtual deck {columns} × {rows}"))
    } else if record.virtual_device {
        Cow::Owned(format!("Virtual {descriptor}"))
    } else {
        Cow::Borrowed(descriptor)
    }
}

fn screensaver_settings(
    site: &'static str,
    saver: &stored::Screensaver,
) -> Result<wire::ScreensaverSettings, DeckError> {
    Ok(wire::ScreensaverSettings {
        enabled: saver.enabled,
        timeout_minutes: SaverPreset::new(saver.timeout_minutes.minutes()).ok_or_else(|| {
            wire_invariant(
                site,
                "settings.screensaver.timeoutMinutes",
                Reason::UnknownValue,
                None,
            )
        })?,
        source: source(saver.source),
        source_id: saver
            .source_id
            .as_ref()
            .map(|value| theme(site, "settings.screensaver.sourceId", value))
            .transpose()?,
        theme_id: saver
            .theme_id
            .as_ref()
            .map(|value| theme(site, "settings.screensaver.themeId", value))
            .transpose()?,
        asset_theme_id: saver
            .asset_theme_id
            .as_ref()
            .map(|value| theme(site, "settings.screensaver.assetThemeId", value))
            .transpose()?,
        // clone: the effective reply owns both optional asset references.
        asset: saver.asset.clone(),
        // clone: the effective reply owns both optional asset references.
        touch_asset: saver.touch_asset.clone(),
        fit: fit(saver.effective_fit()),
        background: saver.background,
    })
}

/// Converts stored preferences to the fully effective reply. Defaults that
/// depend on the descriptor are resolved here, at the storage/wire boundary.
///
/// # Errors
///
/// Logs and returns an internal error if a stored member cannot inhabit its wire type.
pub(crate) fn device_settings(
    site: &'static str,
    value: &stored::DeviceSettings,
    descriptor_id: &str,
    colour_trim_supported: bool,
) -> Result<wire::DeviceSettings, DeckError> {
    let out_of_range = |field| wire_invariant(site, field, Reason::OutOfRange, None);
    wire::DeviceSettings::new(wire::DeviceSettingsParts {
        name: value
            .name
            .as_ref()
            .map(|name| {
                Name::new(name.as_str()).map_err(|error| {
                    wire_invariant(
                        site,
                        "settings.name",
                        error.reason(),
                        Some(name.as_str().len()),
                    )
                })
            })
            .transpose()?,
        brightness: Int::new(value.brightness.get())
            .ok_or_else(|| out_of_range("settings.brightness"))?,
        sleep_after_minutes: SleepPreset::new(value.sleep_after_minutes.minutes()).ok_or_else(
            || {
                wire_invariant(
                    site,
                    "settings.sleepAfterMinutes",
                    Reason::UnknownValue,
                    None,
                )
            },
        )?,
        sleep_on_lock: value.sleep_on_lock,
        swipe_changes_page: value.effective_swipe_changes_page(descriptor_id),
        touch_brightness: value
            .effective_touch_brightness(descriptor_id)
            .map(|percent| {
                Int::new(percent.get()).ok_or_else(|| out_of_range("settings.touchBrightness"))
            })
            .transpose()?,
        colour_trim: colour_trim_supported
            .then(|| {
                let trim = value.effective_colour_trim();
                Ok(wire::ColourTrim {
                    red: Int::new(trim.red.get())
                        .ok_or_else(|| out_of_range("settings.colourTrim.red"))?,
                    green: Int::new(trim.green.get())
                        .ok_or_else(|| out_of_range("settings.colourTrim.green"))?,
                    blue: Int::new(trim.blue.get())
                        .ok_or_else(|| out_of_range("settings.colourTrim.blue"))?,
                    gamma: Int::new(trim.gamma.get())
                        .ok_or_else(|| out_of_range("settings.colourTrim.gamma"))?,
                })
            })
            .transpose()?,
        screensaver: screensaver_settings(site, &value.screensaver)?,
        virtual_surface: value
            .virtual_surface
            .as_ref()
            .map(|surface| {
                Ok(wire::VirtualSurface {
                    key_size: Int::new(surface.key_size.get())
                        .ok_or_else(|| out_of_range("settings.virtual.keySize"))?,
                    opacity: Int::new(surface.opacity.get())
                        .ok_or_else(|| out_of_range("settings.virtual.opacity"))?,
                    visible: surface.visible,
                    placement: placement(surface.placement),
                    edge: edge(surface.edge),
                    monitor: myxstream_ipc::types::Line::new(surface.monitor.as_str()).map_err(
                        |error| {
                            wire_invariant(
                                site,
                                "settings.virtual.monitor",
                                error.reason(),
                                Some(surface.monitor.as_str().len()),
                            )
                        },
                    )?,
                    workspace: myxstream_ipc::types::Line::new(surface.workspace.as_str())
                        .map_err(|error| {
                            wire_invariant(
                                site,
                                "settings.virtual.workspace",
                                error.reason(),
                                Some(surface.workspace.as_str().len()),
                            )
                        })?,
                    x: Int::new(surface.x.get())
                        .ok_or_else(|| out_of_range("settings.virtual.x"))?,
                    y: Int::new(surface.y.get())
                        .ok_or_else(|| out_of_range("settings.virtual.y"))?,
                })
            })
            .transpose()?,
    })
    .map_err(|error| wire_invariant(site, "DeviceSettings", error.reason(), None))
}

/// Converts an effective reply into the canonical explicit stored form.
/// The wire has no absent/default distinction, so `fit` and
/// `swipe_changes_page` are intentionally stored as explicit values. The
///
/// # Errors
///
/// Returns the first wire member that cannot inhabit its stored type.
pub fn device_settings_from_wire(
    value: wire::DeviceSettings,
) -> Result<stored::DeviceSettings, ConversionError> {
    let parts = value.into_parts();
    let saver = parts.screensaver;
    Ok(stored::DeviceSettings {
        name: parts
            .name
            .map(|name| StoredName::new(name.as_str()).ok_or_else(|| fail("name")))
            .transpose()?,
        brightness: stored::Brightness::new(parts.brightness.get())
            .ok_or_else(|| fail("brightness"))?,
        sleep_after_minutes: stored::SleepMinutes::new(i64::from(
            parts.sleep_after_minutes.minutes(),
        ))
        .ok_or_else(|| fail("sleepAfterMinutes"))?,
        sleep_on_lock: parts.sleep_on_lock,
        swipe_changes_page: Some(parts.swipe_changes_page),
        touch_brightness: parts
            .touch_brightness
            .map(|percent| {
                stored::TouchBrightness::new(percent.get()).ok_or_else(|| fail("touchBrightness"))
            })
            .transpose()?,
        colour_trim: parts
            .colour_trim
            .map(|trim| {
                Ok(stored::ColourTrim {
                    red: stored::ColourGain::new(trim.red.get())
                        .ok_or_else(|| fail("colourTrim.red"))?,
                    green: stored::ColourGain::new(trim.green.get())
                        .ok_or_else(|| fail("colourTrim.green"))?,
                    blue: stored::ColourGain::new(trim.blue.get())
                        .ok_or_else(|| fail("colourTrim.blue"))?,
                    gamma: stored::ColourGamma::new(trim.gamma.get())
                        .ok_or_else(|| fail("colourTrim.gamma"))?,
                })
            })
            .transpose()?,
        screensaver: stored::Screensaver {
            enabled: saver.enabled,
            timeout_minutes: stored::ScreensaverMinutes::new(i64::from(
                saver.timeout_minutes.minutes(),
            ))
            .ok_or_else(|| fail("screensaver.timeoutMinutes"))?,
            source: stored_source(saver.source),
            source_id: saver.source_id.as_ref().map(stored_theme).transpose()?,
            theme_id: saver.theme_id.as_ref().map(stored_theme).transpose()?,
            asset_theme_id: saver
                .asset_theme_id
                .as_ref()
                .map(stored_theme)
                .transpose()?,
            asset: saver.asset,
            touch_asset: saver.touch_asset,
            fit: Some(stored_fit(saver.fit)),
            background: saver.background,
        },
        virtual_surface: parts
            .virtual_surface
            .map(|surface| {
                Ok(stored::VirtualSurface {
                    key_size: stored::VirtualKeySize::new(surface.key_size.get())
                        .ok_or_else(|| fail("virtual.keySize"))?,
                    opacity: stored::VirtualOpacity::new(surface.opacity.get())
                        .ok_or_else(|| fail("virtual.opacity"))?,
                    visible: surface.visible,
                    placement: stored_placement(surface.placement),
                    edge: stored_edge(surface.edge),
                    monitor: stored::VirtualMonitor::new(surface.monitor.as_str())
                        .ok_or_else(|| fail("virtual.monitor"))?,
                    workspace: stored::VirtualWorkspace::new(surface.workspace.as_str())
                        .ok_or_else(|| fail("virtual.workspace"))?,
                    x: stored::VirtualCoordinate::new(surface.x.get())
                        .ok_or_else(|| fail("virtual.x"))?,
                    y: stored::VirtualCoordinate::new(surface.y.get())
                        .ok_or_else(|| fail("virtual.y"))?,
                })
            })
            .transpose()?,
    })
}
