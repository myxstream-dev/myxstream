use std::{borrow::Cow, collections::HashMap};

use myxstream_core::skin::Color;

use crate::Raster;
use crate::palette::{ARTWORK_ROLES, ArtworkPalette, byte};

/// Distinct colours remembered per retint before the memo is reset.
///
/// The mapping is a pure function of the colour, so a reset changes no
/// output; it only bounds memory for a raster with millions of distinct
/// colours (at most 8,000,000 by the raster size guard).
const MAX_MEMO_COLOURS: usize = 65_536;

/// One unpremultiplied RGBA pixel.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    const fn color(self) -> Color {
        Color::from_channels(self.red, self.green, self.blue)
    }
}

/// Retints pixels through exact roles and the three nearest source colours.
///
/// The borrowed result denotes the identity short circuit for absent,
/// empty, or effectively equal palettes.
#[must_use]
pub fn retint<'a>(
    pixels: &'a [Rgba],
    source: Option<&ArtworkPalette>,
    target: Option<&ArtworkPalette>,
) -> Cow<'a, [Rgba]> {
    let Some(mut palette_map) = Mapper::new(source, target) else {
        return Cow::Borrowed(pixels);
    };
    let recoloured = pixels
        .iter()
        .map(|pixel| {
            let color = palette_map.map(pixel.color());
            Rgba::new(color.red, color.green, color.blue, pixel.alpha)
        })
        .collect();
    Cow::Owned(recoloured)
}

/// Retints a whole raster from the palette it was drawn in to a live
/// palette.
///
/// Alpha is preserved. The borrowed result is the identity short
/// circuit: either palette absent or empty, or every role pair already
/// equal. User-imported images are never passed here.
#[must_use]
pub fn retint_raster<'a>(
    raster: &'a Raster,
    source: Option<&ArtworkPalette>,
    target: Option<&ArtworkPalette>,
) -> Cow<'a, Raster> {
    let Some(mut palette_map) = Mapper::new(source, target) else {
        return Cow::Borrowed(raster);
    };
    // clone: the result is a recoloured copy; the input stays unchanged.
    let mut result = raster.clone();
    palette_map.map_raster(&mut result);
    Cow::Owned(result)
}

pub(crate) fn retint_raster_in_place(
    raster: &mut Raster,
    source: &ArtworkPalette,
    target: &ArtworkPalette,
) {
    if let Some(mut palette_map) = Mapper::new(Some(source), Some(target)) {
        palette_map.map_raster(raster);
    }
}

/// The role pairs of one retint plus a bounded memo of mapped colours.
struct Mapper {
    pairs: Vec<(Color, Color)>,
    memo: HashMap<Color, Color>,
}

impl Mapper {
    fn new(source: Option<&ArtworkPalette>, target: Option<&ArtworkPalette>) -> Option<Self> {
        let (source, target) = (source?, target?);
        if source.is_empty() || target.is_empty() {
            return None;
        }
        let pairs = role_pairs(source, target);
        if pairs.is_empty() || pairs.iter().all(|(left, right)| left == right) {
            return None;
        }
        Some(Self {
            pairs,
            memo: HashMap::new(),
        })
    }

    fn map_raster(&mut self, raster: &mut Raster) {
        for [red, green, blue, _alpha] in raster.pixels_mut() {
            let color = self.map(Color::from_channels(*red, *green, *blue));
            *red = color.red;
            *green = color.green;
            *blue = color.blue;
        }
    }

    fn map(&mut self, color: Color) -> Color {
        if let Some(mapped) = self.memo.get(&color) {
            return *mapped;
        }
        let mapped = mapped_color(color, &self.pairs);
        if self.memo.len() >= MAX_MEMO_COLOURS {
            self.memo.clear();
        }
        self.memo.insert(color, mapped);
        mapped
    }
}

fn role_pairs(source: &ArtworkPalette, target: &ArtworkPalette) -> Vec<(Color, Color)> {
    let mut result = Vec::new();
    let mut seen = Vec::new();
    for role in ARTWORK_ROLES {
        if let Some(left) = source.role(role)
            && !seen.contains(&left)
        {
            result.push((left, target.role(role).unwrap_or(left)));
            seen.push(left);
        }
    }
    for (source_color, target_color) in source.ramp().iter().zip(target.ramp()) {
        if let Some(left) = source_color
            && !seen.contains(left)
        {
            result.push((*left, target_color.unwrap_or(*left)));
            seen.push(*left);
        }
    }
    result
}

fn mapped_color(pixel: Color, pairs: &[(Color, Color)]) -> Color {
    let mut ranked = [(u32::MAX, pixel); 3];
    for (source, target) in pairs {
        let distance = distance(pixel, *source);
        if distance == 0 {
            return *target;
        }
        // Insert after equal distances and shift the remaining candidates.
        let mut candidate = (distance, *target);
        for entry in ranked.iter_mut().skip_while(|(best, _)| distance >= *best) {
            std::mem::swap(entry, &mut candidate);
        }
    }
    let count = pairs.len();
    let weights = ranked.map(|(distance, _)| 1.0 / (f64::from(distance) + 64.0));
    let total = weights.iter().take(count).sum::<f64>();
    let channel = |select: fn(Color) -> u8| {
        let value = weights
            .iter()
            .zip(&ranked)
            .take(count)
            .map(|(weight, (_, target))| f64::from(select(*target)) * weight)
            .sum::<f64>()
            / total;
        byte(value.round_ties_even())
    };
    Color::from_channels(
        channel(|color| color.red),
        channel(|color| color.green),
        channel(|color| color.blue),
    )
}

fn distance(left: Color, right: Color) -> u32 {
    let square = |left: u8, right: u8| {
        let difference = i32::from(left) - i32::from(right);
        difference.unsigned_abs().pow(2)
    };
    square(left.red, right.red) + square(left.green, right.green) + square(left.blue, right.blue)
}
