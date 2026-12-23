//! Container tray caption measurement, wrapping and accessible text.

use super::{ContainerTileVm, shaped_text_width};
use unicode_segmentation::UnicodeSegmentation as _;

pub(super) struct TrayCaption {
    pub(super) text: String,
    pub(super) lines: usize,
}

/// Lay out the caption within its column and line budget. Break
/// two-part captions at their separator first. An overlong word is elided
/// at a grapheme boundary.
pub(super) fn tray_caption(
    content: &str,
    font: iced::Font,
    pixels: f32,
    width: f32,
    max_lines: usize,
) -> TrayCaption {
    if let Some((first, second)) = content
        .split_once(" · ")
        .filter(|(first, second)| !first.is_empty() && !second.is_empty())
        && shaped_text_width(content, font, pixels) > width
    {
        let first = wrap_tray_words(first, font, pixels, width, 1);
        if max_lines <= 1 {
            let mut text = first.text;
            ellipsise_tray_line(&mut text, font, pixels, width);
            return TrayCaption { text, lines: 1 };
        }
        let second = wrap_tray_words(second, font, pixels, width, max_lines - 1);
        return TrayCaption {
            text: format!("{}\n{}", first.text, second.text),
            lines: first.lines + second.lines,
        };
    }
    wrap_tray_words(content, font, pixels, width, max_lines)
}

fn tray_caption_is_whole(content: &str, caption: &str) -> bool {
    content
        .split_whitespace()
        .filter(|word| *word != "·")
        .eq(caption.split_whitespace().filter(|word| *word != "·"))
}

fn tray_fields_fit(
    name: (&str, f32),
    summary: Option<(&str, f32)>,
    timing: Option<(&str, f32)>,
    font: iced::Font,
    width: f32,
) -> bool {
    let mut lines_left = 3_usize;
    let name_lines = lines_left
        .saturating_sub(usize::from(summary.is_some()) + usize::from(timing.is_some()))
        .max(1);
    let name_caption = tray_caption(name.0, font, name.1, width, name_lines);
    if !tray_caption_is_whole(name.0, &name_caption.text) {
        return false;
    }
    lines_left = lines_left.saturating_sub(name_caption.lines);
    if let Some((summary, pixels)) = summary {
        let summary_lines = lines_left
            .saturating_sub(usize::from(timing.is_some()))
            .max(1);
        let summary_caption = tray_caption(summary, font, pixels, width, summary_lines);
        if !tray_caption_is_whole(summary, &summary_caption.text) {
            return false;
        }
        lines_left = lines_left.saturating_sub(summary_caption.lines);
    }
    timing.is_none_or(|(timing, pixels)| {
        let timing_caption = tray_caption(timing, font, pixels, width, lines_left.max(1));
        tray_caption_is_whole(timing, &timing_caption.text)
    })
}

pub(super) fn tray_fields_width(
    minimum: f32,
    cap: f32,
    name: (&str, f32),
    summary: Option<(&str, f32)>,
    timing: Option<(&str, f32)>,
    font: iced::Font,
) -> f32 {
    let mut width = minimum.ceil();
    if width >= cap {
        return width;
    }
    let mut upper = shaped_text_width(name.0, font, name.1);
    if let Some((summary, pixels)) = summary {
        upper = upper.max(shaped_text_width(summary, font, pixels));
    }
    if let Some((timing, pixels)) = timing {
        upper = upper.max(shaped_text_width(timing, font, pixels));
    }
    let upper = width.max(upper).ceil().min(cap);
    if upper >= cap && !tray_fields_fit(name, summary, timing, font, cap) {
        return cap;
    }
    loop {
        if tray_fields_fit(name, summary, timing, font, width) || width >= upper {
            return width;
        }
        width = (width + 1.0).min(upper);
    }
}

fn wrap_tray_words(
    content: &str,
    font: iced::Font,
    pixels: f32,
    width: f32,
    max_lines: usize,
) -> TrayCaption {
    if !content.contains('\n') && shaped_text_width(content, font, pixels) <= width {
        return TrayCaption {
            text: content.to_owned(),
            lines: 1,
        };
    }
    let mut words = content.split_whitespace().peekable();
    let mut lines = Vec::new();
    while words.peek().is_some() && lines.len() < max_lines {
        let mut line = String::new();
        while let Some(&word) = words.peek() {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if shaped_text_width(&candidate, font, pixels) > width {
                if line.is_empty() {
                    line = candidate;
                    ellipsise_tray_line(&mut line, font, pixels, width);
                    words.next();
                }
                break;
            }
            line = candidate;
            words.next();
        }
        lines.push(line);
    }
    if words.peek().is_some()
        && let Some(last) = lines.last_mut()
    {
        ellipsise_tray_line(last, font, pixels, width);
    }
    // Keep the original text when word wrapping alone fits. Explicit
    // line breaks hold shortened lines in place for the painter.
    let text = if content == lines.join(" ") {
        content.to_owned()
    } else {
        lines.join("\n")
    };
    TrayCaption {
        text,
        lines: lines.len().max(1),
    }
}

fn ellipsise_tray_line(line: &mut String, font: iced::Font, pixels: f32, width: f32) {
    if line.ends_with('…') && shaped_text_width(line, font, pixels) <= width {
        return;
    }
    while shaped_text_width(&format!("{line}…"), font, pixels) > width {
        if let Some(space) = line.rfind(' ') {
            line.truncate(space);
        } else {
            let boundaries: Vec<_> = line
                .grapheme_indices(true)
                .map(|(index, _)| index)
                .collect();
            let fitting = boundaries.partition_point(|&end| {
                line.get(..end).is_some_and(|prefix| {
                    shaped_text_width(&format!("{prefix}…"), font, pixels) <= width
                })
            });
            let end = boundaries
                .get(fitting.saturating_sub(1))
                .copied()
                .unwrap_or_default();
            line.truncate(end);
            break;
        }
    }
    if shaped_text_width("…", font, pixels) <= width {
        line.push('…');
    }
}

pub(super) fn tile_accessible_text(caption: &str, tile: &ContainerTileVm) -> String {
    if tile.missing {
        return caption.to_owned();
    }
    [caption, &tile.summary, &tile.timing]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) fn tray_count_on_first_line(
    line_width: f32,
    count_width: f32,
    item_gap: f32,
    header_width: f32,
) -> bool {
    line_width + item_gap + count_width > header_width
}
