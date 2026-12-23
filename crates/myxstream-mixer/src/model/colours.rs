//! Deterministic mixer colour selection and seeding.

use super::{Channel, MixerModel, SWATCHES};

/// Deterministic output colour seed: sum Unicode code points modulo six.
#[must_use]
fn output_colour_for(id: &str) -> &'static str {
    let sum = id.chars().fold(0_u32, |sum, character| {
        sum.wrapping_add(u32::from(character))
    });
    let index = usize::try_from(sum).map_or(0, |value| value % SWATCHES.len());
    SWATCHES.get(index).copied().unwrap_or("red")
}

/// Deterministic displayed fallback colour for migrated Input Channels.
#[must_use]
fn channel_colour_for_icon(icon: &str) -> Option<&'static str> {
    match icon {
        "music" => Some("green"),
        "voice" | "call" => Some("blue"),
        "chat" | "stream" => Some("magenta"),
        "game" => Some("red"),
        "system" | "alerts" => Some("yellow"),
        "browser" => Some("cyan"),
        _ => None,
    }
}

/// Select a least-used swatch using an injected index to break ties.
#[must_use]
pub fn least_used_colour(channels: &[Channel], tie_index: usize) -> &'static str {
    least_used_swatch(channels.iter().map(|item| item.colour.as_str()), tie_index)
}

/// The swatch least used among `colours`; `tie_index` picks among equally
/// used swatches, in swatch order.
#[must_use]
pub fn least_used_swatch<'a>(
    colours: impl IntoIterator<Item = &'a str>,
    tie_index: usize,
) -> &'static str {
    let mut counts = [0_usize; SWATCHES.len()];
    for colour in colours {
        for (swatch, count) in SWATCHES.iter().zip(&mut counts) {
            if *swatch == colour {
                *count += 1;
            }
        }
    }
    let minimum = counts.into_iter().min().unwrap_or(0);
    let candidates: Vec<&str> = SWATCHES
        .into_iter()
        .zip(counts)
        .filter_map(|(colour, count)| (count == minimum).then_some(colour))
        .collect();
    candidates
        .get(tie_index % candidates.len())
        .copied()
        .unwrap_or("red")
}

/// Seed blank channel and mix colours. Returns the number changed.
pub fn seed_missing_colours(model: &mut MixerModel) -> usize {
    let mut count = 0;
    for channel in &mut model.channels {
        if channel.colour.is_empty()
            && let Some(colour) = channel_colour_for_icon(&channel.icon)
        {
            channel.colour = colour.to_owned();
            count += 1;
        }
    }
    for mix in &mut model.mixes {
        if mix.colour.is_empty() {
            mix.colour = output_colour_for(&mix.id).to_owned();
            count += 1;
        }
    }
    count
}
