//! `tiny-skia` painting for one virtual-deck shm buffer.

use tiny_skia::{
    BlendMode, FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap, SpreadMode,
    Stroke, Transform,
};

use super::VirtualFace;
use super::model::{Model, Palette, Rect, Rgba, panel_rect};

/// The centred handle grip is 28 by 4 logical pixels.
pub const GRIP_WIDTH: f32 = 28.0;
pub const GRIP_HEIGHT: f32 = 4.0;

/// Paints the current logical model at an integer Wayland buffer scale.
#[must_use]
pub fn paint(model: &Model, scale: i32) -> Option<Pixmap> {
    let geometry = model.geometry()?;
    if !model.visible() || geometry.surface.width == 0 || geometry.surface.height == 0 {
        return None;
    }
    let scale = scale.max(1).cast_unsigned();
    let width = geometry.surface.width.checked_mul(scale)?;
    let height = geometry.surface.height.checked_mul(scale)?;
    let mut pixmap = Pixmap::new(width, height)?;
    let alpha_factor = model.panel_alpha();
    let palette = model.palette();
    let mut panel = palette.panel;
    panel.alpha = scaled_alpha(panel.alpha, alpha_factor);
    fill_rounded(
        &mut pixmap,
        panel_rect(&geometry),
        palette.panel_radius,
        panel,
        scale,
        BlendMode::SourceOver,
    );
    if let Some(handle) = model.handle_rect() {
        let grip = Rect {
            x: handle.x + (handle.width - GRIP_WIDTH) / 2.0,
            y: handle.y + (handle.height - GRIP_HEIGHT) / 2.0,
            width: GRIP_WIDTH,
            height: GRIP_HEIGHT,
        };
        fill_rounded(
            &mut pixmap,
            grip,
            palette.key_radius,
            palette.grip,
            scale,
            BlendMode::SourceOver,
        );
    }

    let inks = KeyInks::new(model, &palette, alpha_factor);
    for index in 0..model.columns().saturating_mul(model.rows()) {
        if let Some(rect) = model.key_rect(index) {
            paint_key(&mut pixmap, model, &palette, &inks, index, rect, scale);
        }
    }
    Some(pixmap)
}

/// The per-paint key colours, with the panel opacity applied.
struct KeyInks {
    /// An empty key's ground.
    tile: Rgba,
    /// Every key's outline, and the hovered key's.
    outline: Rgba,
    hover: Rgba,
    wash: Option<Rgba>,
}

impl KeyInks {
    /// An empty key's ground and every key's outline
    /// are panel chrome at the panel's opacity, so the chrome reads as one
    /// translucent layer.
    fn new(model: &Model, palette: &Palette, alpha_factor: f32) -> Self {
        let scaled = |mut colour: Rgba| {
            colour.alpha = scaled_alpha(colour.alpha, alpha_factor);
            colour
        };
        Self {
            tile: scaled(palette.tile),
            outline: scaled(palette.outline),
            hover: scaled(palette.hover),
            wash: model.wash_colour(),
        }
    }
}

/// Paints key `index`: its ground, then the wash or its face, the pressed
/// fill and offline dimming, then its one outline outside the tile:
/// the slot frame, or the current colour under the
/// pointer.
fn paint_key(
    pixmap: &mut Pixmap,
    model: &Model,
    palette: &Palette,
    inks: &KeyInks,
    index: usize,
    rect: Rect,
    scale: u32,
) {
    let radius = palette.key_radius;
    fill_rounded(pixmap, rect, radius, inks.tile, scale, BlendMode::Source);
    let face = model.faces().get(index).and_then(Option::as_ref);
    // The wash is the unprepared deck's face, drawn opaque as a face is. Like
    // a physical deck's wash override it hides any published face; only a
    // set-up preview replaces it, and then nothing is washing.
    if let Some(wash) = inks.wash {
        fill_rounded(pixmap, rect, radius, wash, scale, BlendMode::SourceOver);
    } else if let Some(face) = face {
        if model.shows_setup_preview() {
            // A set-up tile is one colour framed and
            // corner-masked for a physical deck's key. The surface shows
            // the plain colour in its own rounded key, as the hero does.
            fill_rounded(
                pixmap,
                rect,
                radius,
                face.centre,
                scale,
                BlendMode::SourceOver,
            );
        } else {
            draw_face(pixmap, face, rect, radius, scale);
        }
    }
    if model.is_pressed(index) {
        fill_rounded(
            pixmap,
            rect,
            radius,
            palette.pressed,
            scale,
            BlendMode::SourceOver,
        );
    }
    let mut outline = if model.hovered() == Some(index) {
        inks.hover
    } else {
        inks.outline
    };
    if !model.connected() {
        // `SourceAtop` dims what is there without adding coverage, so an
        // offline key keeps the panel's opacity.
        let mut offline = palette.panel;
        offline.alpha = scaled_alpha(255, 1.0 - palette.offline_alpha);
        fill_rounded(pixmap, rect, radius, offline, scale, BlendMode::SourceAtop);
        // The stroke outside the key gets the same dimming, keeping its
        // own coverage.
        outline = over(offline, outline);
    }
    stroke_outside(pixmap, rect, radius, palette.outline_width, outline, scale);
}

/// `top` source-over `bottom`, keeping `bottom`'s alpha (8-bit sRGB).
fn over(top: Rgba, bottom: Rgba) -> Rgba {
    let alpha = u16::from(top.alpha);
    let mix = |top: u8, bottom: u8| {
        let mixed = (u16::from(top) * alpha + u16::from(bottom) * (255 - alpha) + 127) / 255;
        u8::try_from(mixed).unwrap_or(u8::MAX)
    };
    Rgba {
        red: mix(top.red, bottom.red),
        green: mix(top.green, bottom.green),
        blue: mix(top.blue, bottom.blue),
        alpha: bottom.alpha,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the product opacity is clamped to 0..=1"
)]
fn scaled_alpha(alpha: u8, factor: f32) -> u8 {
    (f32::from(alpha) * factor.clamp(0.0, 1.0)).round() as u8
}

/// Draws `face` fitted into `rect` and clipped to the rounded key shape
/// so a square face never shows outside the key's outline.
#[expect(
    clippy::cast_precision_loss,
    reason = "buffer scale and bounded face dimensions are exactly representable"
)]
fn draw_face(target: &mut Pixmap, face: &VirtualFace, rect: Rect, radius: f32, scale: u32) {
    let source = &face.pixmap;
    let factor = scale as f32;
    let face_aspect = source.width() as f32 / source.height() as f32;
    let rect_aspect = rect.width / rect.height;
    let (width, height) = if face_aspect > rect_aspect {
        (rect.width, rect.width / face_aspect)
    } else {
        (rect.height * face_aspect, rect.height)
    };
    // The fitted face's own rectangle, so `Pad` never extends its edge
    // pixels into a letterbox.
    let shape = Rect {
        x: rect.x + (rect.width - width) / 2.0,
        y: rect.y + (rect.height - height) / 2.0,
        width,
        height,
    };
    let transform = Transform::from_row(
        width * factor / source.width() as f32,
        0.0,
        0.0,
        height * factor / source.height() as f32,
        shape.x * factor,
        shape.y * factor,
    );
    let Some(path) = rounded_path(shape, radius, scale) else {
        return;
    };
    let paint = Paint {
        shader: Pattern::new(
            source.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            transform,
        ),
        anti_alias: true,
        ..Paint::default()
    };
    target.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn fill_rounded(
    pixmap: &mut Pixmap,
    rect: Rect,
    radius: f32,
    colour: Rgba,
    scale: u32,
    blend_mode: BlendMode,
) {
    let Some(path) = rounded_path(rect, radius, scale) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(colour.red, colour.green, colour.blue, colour.alpha);
    paint.anti_alias = true;
    paint.blend_mode = blend_mode;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

/// Strokes `width` logical pixels lying wholly outside `rect`, rounded at
/// `radius` along `rect`'s edge. The pixels it covers belong to the panel,
/// so the stroke replaces them (`Source`) at its own alpha, as the tile
/// does.
fn stroke_outside(
    pixmap: &mut Pixmap,
    rect: Rect,
    radius: f32,
    width: f32,
    colour: Rgba,
    scale: u32,
) {
    let half = width / 2.0;
    let outset = Rect {
        x: rect.x - half,
        y: rect.y - half,
        width: rect.width + width,
        height: rect.height + width,
    };
    stroke_path(
        pixmap,
        outset,
        radius + half,
        width,
        colour,
        scale,
        BlendMode::Source,
    );
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Wayland integer buffer scale is small and exactly representable"
)]
fn stroke_path(
    pixmap: &mut Pixmap,
    rect: Rect,
    radius: f32,
    width: f32,
    colour: Rgba,
    scale: u32,
    blend_mode: BlendMode,
) {
    let Some(path) = rounded_path(rect, radius, scale) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(colour.red, colour.green, colour.blue, colour.alpha);
    paint.anti_alias = true;
    paint.blend_mode = blend_mode;
    pixmap.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: width * scale as f32,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Wayland integer buffer scale is small and exactly representable"
)]
fn rounded_path(rect: Rect, radius: f32, scale: u32) -> Option<Path> {
    let scale = scale as f32;
    let x = rect.x * scale;
    let y = rect.y * scale;
    let width = rect.width * scale;
    let height = rect.height * scale;
    let radius = (radius * scale).clamp(0.0, width.min(height) / 2.0);
    let control = radius * 0.552_284_8;
    let right = x + width;
    let bottom = y + height;
    let mut path = PathBuilder::new();
    path.move_to(x + radius, y);
    path.line_to(right - radius, y);
    path.cubic_to(
        right - radius + control,
        y,
        right,
        y + radius - control,
        right,
        y + radius,
    );
    path.line_to(right, bottom - radius);
    path.cubic_to(
        right,
        bottom - radius + control,
        right - radius + control,
        bottom,
        right - radius,
        bottom,
    );
    path.line_to(x + radius, bottom);
    path.cubic_to(
        x + radius - control,
        bottom,
        x,
        bottom - radius + control,
        x,
        bottom - radius,
    );
    path.line_to(x, y + radius);
    path.cubic_to(
        x,
        y + radius - control,
        x + radius - control,
        y,
        x + radius,
        y,
    );
    path.close();
    path.finish()
}

#[cfg(test)]
mod tests;
