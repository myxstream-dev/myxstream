//! Contrast masks for a free title over authored artwork.

use super::{RenderError, TextLayer, TextPlan, dilate_mask};

pub(super) struct OutlineMask {
    pub(super) mask: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) radius: u32,
}

pub(super) struct TitleContrast {
    pub(super) edge: OutlineMask,
    pub(super) fill: TextLayer,
}

pub(super) fn title_layer(layer: &TextLayer, plan: &TextPlan) -> Result<TextLayer, RenderError> {
    let mut mask = layer.mask.clone(); // clone: the title mask is edited independently of the complete layer.
    let title_end = plan
        .padding
        .saturating_add(
            u32::try_from(plan.readout_line_start)
                .unwrap_or(u32::MAX)
                .saturating_mul(plan.line_height),
        )
        .min(layer.height);
    let first_readout = usize::try_from(u64::from(title_end) * u64::from(layer.width))
        .map_err(|_| RenderError::ImageTooLarge)?;
    mask.get_mut(first_readout..)
        .ok_or(RenderError::ImageTooLarge)?
        .fill(0);
    Ok(TextLayer {
        mask,
        width: layer.width,
        height: layer.height,
    })
}

pub(super) fn outlined_title_mask(
    title: &TextLayer,
    raster_size: f32,
    radius: u32,
) -> Result<OutlineMask, RenderError> {
    let width = title.width.saturating_add(radius.saturating_mul(2));
    let height = title.height.saturating_add(radius.saturating_mul(2));
    let len = usize::try_from(u64::from(width) * u64::from(height))
        .map_err(|_| RenderError::ImageTooLarge)?;
    let mut expanded = vec![0; len];
    for y in 0..title.height {
        let source_start = usize::try_from(u64::from(y) * u64::from(title.width))
            .map_err(|_| RenderError::ImageTooLarge)?;
        let source_end = source_start
            .checked_add(usize::try_from(title.width).map_err(|_| RenderError::ImageTooLarge)?)
            .ok_or(RenderError::ImageTooLarge)?;
        let target_start = usize::try_from(
            u64::from(y.saturating_add(radius)) * u64::from(width) + u64::from(radius),
        )
        .map_err(|_| RenderError::ImageTooLarge)?;
        let target_end = target_start
            .checked_add(usize::try_from(title.width).map_err(|_| RenderError::ImageTooLarge)?)
            .ok_or(RenderError::ImageTooLarge)?;
        let source = title
            .mask
            .get(source_start..source_end)
            .ok_or(RenderError::ImageTooLarge)?;
        let target = expanded
            .get_mut(target_start..target_end)
            .ok_or(RenderError::ImageTooLarge)?;
        target.copy_from_slice(source);
    }
    let dilated = dilate_mask(&expanded, width, height, radius)?;
    let mut ring = dilated
        .iter()
        .zip(&expanded)
        .map(|(outer, fill)| outer.saturating_sub(*fill))
        .collect::<Vec<_>>();
    let fill_weight = expanded.iter().map(|value| u64::from(*value)).sum::<u64>();
    let ring_weight = ring.iter().map(|value| u64::from(*value)).sum::<u64>();
    let size_opacity = ((raster_size * 255.0 / 36.0).round() as u32).clamp(64, 255);
    let weight_opacity = if ring_weight == 0 {
        0
    } else {
        u32::try_from(
            fill_weight.saturating_mul(3).saturating_mul(255) / ring_weight.saturating_mul(4),
        )
        .unwrap_or(u32::MAX)
        .min(255)
    };
    let opacity = size_opacity.min(weight_opacity);
    for value in &mut ring {
        *value = u8::try_from((u32::from(*value) * opacity + 127) / 255)
            .map_err(|_| RenderError::ImageTooLarge)?;
    }
    Ok(OutlineMask {
        mask: ring,
        width,
        height,
        radius,
    })
}
