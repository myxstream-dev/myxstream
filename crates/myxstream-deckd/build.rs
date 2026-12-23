use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::Value;

const KEY_SIZES: [u32; 7] = [72, 80, 96, 112, 120, 144, 288];
const BOX_SIZES: [u32; 10] = [11, 12, 13, 14, 16, 20, 22, 24, 28, 32];
const RETIRED_SVG_ROUTES: [(&str, &str); 14] = [
    ("pause", "cyan"),
    ("set-level", "blue"),
    ("airhorn", "orange"),
    ("slow-clap", "orange"),
    ("cymbal-crash", "orange"),
    ("drum-roll", "orange"),
    ("boing", "orange"),
    ("laser", "orange"),
    ("coin", "orange"),
    ("power-up", "orange"),
    ("ding", "orange"),
    ("pop", "orange"),
    ("crickets", "orange"),
    ("tada", "orange"),
];

#[derive(Clone)]
struct Reference {
    id: String,
    glyph: String,
    field: [u8; 3],
    ink: [u8; 3],
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = path_from_env("CARGO_MANIFEST_DIR")?;
    let output = path_from_env("OUT_DIR")?;
    let source_root = manifest.join("assets/glyph-svg");
    let widgets = manifest.join("../myxstream-widgets/assets/icons");
    println!("cargo:rerun-if-changed={}", source_root.display());
    println!(
        "cargo:rerun-if-changed={}",
        widgets.join("channel").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        widgets.join("device").display()
    );
    println!("cargo:rerun-if-env-changed=MYXSTREAM_RETIRED_GLYPH_SOURCE");
    println!("cargo:rerun-if-env-changed=MYXSTREAM_RETIRED_GLYPH_OUTPUT");
    render_retired_svg_routes()?;
    let deck_keys = read_json(&manifest.join("assets/deck-keys-manifest.json"))?;
    let actions = read_json(&manifest.join("assets/action-glyph-library.json"))?;
    let icons = read_json(&widgets.join("icons-manifest.json"))?;
    let references = references(&deck_keys, &actions)?;
    let mut glyphs = references
        .iter()
        .map(|row| row.glyph.clone()) // clone: the source inventory owns ids independently of manifest rows.
        .collect::<BTreeSet<_>>();
    glyphs.insert(String::from("device-notfound"));

    let source_ids = svg_ids(&source_root)?;
    if glyphs != source_ids {
        return Err(set_mismatch("root glyph SVGs", &glyphs, &source_ids).into());
    }

    let mut sources = BTreeMap::new();
    for id in &glyphs {
        sources.insert(
            id.clone(), // clone: the path map owns the id while the inventory remains available for validation.
            source_root.join(format!("{id}.svg")),
        );
    }
    for set in ["channel", "device"] {
        let ids = manifest_ids(&icons, set)?;
        let expected = ids.iter().cloned().collect::<BTreeSet<_>>();
        let directory = widgets.join(set);
        let actual = svg_ids(&directory)?;
        if expected != actual {
            return Err(set_mismatch(&format!("{set} SVGs"), &expected, &actual).into());
        }
        for id in ids {
            let key = format!("channel-{id}");
            sources.insert(key, directory.join(format!("{id}.svg")));
        }
    }
    if sources.len() != 137 {
        return Err(io::Error::other(format!(
            "expected 137 bundled glyphs, found {}",
            sources.len()
        ))
        .into());
    }

    let mut rendered = BTreeMap::new();
    for (id, source) in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
        let svg = fs::read_to_string(source)?;
        for size in KEY_SIZES {
            let first = render_key_mask(&svg, size)?;
            let second = render_key_mask(&svg, size)?;
            verify_render(id, size, &first, &second)?;
            write_generated(&output, "glyph-masks/key", size, id, &first)?;
        }
        for size in BOX_SIZES {
            let first = render_box_mask(&svg, size)?;
            let second = render_box_mask(&svg, size)?;
            verify_render(id, size, &first, &second)?;
            write_generated(&output, "glyph-masks/box", size, id, &first)?;
        }
        rendered.insert(
            id.clone(), // clone: rendered sources are indexed after the path inventory iteration ends.
            svg,
        );
    }

    for reference in &references {
        let svg = rendered
            .get(&reference.glyph)
            .ok_or_else(|| io::Error::other(format!("no rendered glyph {}", reference.glyph)))?;
        let alpha = render_key_alpha(svg, 144)?;
        let png = render_reference(&alpha, reference.field, reference.ink)?;
        write(
            output
                .join("glyph-refs")
                .join(format!("{}.png", reference.id)),
            &png,
        )?;
    }
    write_table(&output, sources.keys(), &references)?;
    Ok(())
}

/// Renders reference PNGs for the compatibility digest table when source
/// and output directories are supplied.
fn render_retired_svg_routes() -> Result<(), Box<dyn Error>> {
    let Some(source) = env::var_os("MYXSTREAM_RETIRED_GLYPH_SOURCE") else {
        return Ok(());
    };
    let output = env::var_os("MYXSTREAM_RETIRED_GLYPH_OUTPUT")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("MYXSTREAM_RETIRED_GLYPH_OUTPUT is unset"))?;
    let source = PathBuf::from(source);
    for (id, role) in RETIRED_SVG_ROUTES {
        let svg = fs::read_to_string(source.join(format!("{id}.svg")))?;
        let mask = render_retired_mask(&svg, 144)?;
        let reference = render_retired_reference(&mask, role)?;
        write(output.join(format!("{id}.png")), &reference)?;
    }
    Ok(())
}

fn render_retired_mask(svg: &str, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &options)?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| io::Error::other("glyph pixmap is too large"))?;
    let glyph_box = size / 2;
    let left = size / 4;
    let top = size.saturating_mul(22) / 144;
    let tree_size = tree.size();
    let glyph_box_f32 = f32::from(u16::try_from(glyph_box)?);
    let inset = glyph_box_f32 * 0.05;
    let content_box = glyph_box_f32 - inset * 2.0;
    let scale = (content_box / tree_size.width()).min(content_box / tree_size.height());
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        f32::from(u16::try_from(left)?) + inset + (content_box - tree_size.width() * scale) / 2.0,
        f32::from(u16::try_from(top)?) + inset + (content_box - tree_size.height() * scale) / 2.0,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    for (index, pixel) in pixmap
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = u32::try_from(index)? % size;
        let y = u32::try_from(index)? / size;
        if x < left || x >= left + glyph_box || y < top || y >= top + glyph_box {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        } else {
            let coverage = pixel[3];
            pixel.copy_from_slice(&[coverage, coverage, coverage, 255]);
        }
    }
    Ok(pixmap.encode_png()?)
}

fn render_retired_reference(mask: &[u8], role: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let mask = tiny_skia::Pixmap::decode_png(mask)?;
    let mut reference = tiny_skia::Pixmap::new(144, 144)
        .ok_or_else(|| io::Error::other("reference pixmap is too large"))?;
    let field = match role {
        "blue" => [122, 162, 247],
        "cyan" => [125, 207, 255],
        _ => [255, 158, 100],
    };
    let deep = [26, 27, 38];
    for (index, pixel) in reference
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = u32::try_from(index % 144)?;
        let y = u32::try_from(index / 144)?;
        let dither = (114..120).contains(&y) && x % 12 < 6;
        let band = y >= 120 || dither;
        let dim = |channel| u8::try_from((u16::from(channel) * 184 + 127) / 255);
        let base = if band {
            [dim(field[0])?, dim(field[1])?, dim(field[2])?]
        } else {
            field
        };
        let alpha = mask.data().get(index * 4).copied().unwrap_or(0);
        let blend = |back: u8, front: u8| {
            u8::try_from(
                (u16::from(back) * u16::from(255 - alpha)
                    + u16::from(front) * u16::from(alpha)
                    + 127)
                    / 255,
            )
        };
        pixel.copy_from_slice(&[
            blend(base[0], deep[0])?,
            blend(base[1], deep[1])?,
            blend(base[2], deep[2])?,
            255,
        ]);
    }
    Ok(reference.encode_png()?)
}

fn path_from_env(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other(format!("{name} is unset")).into())
}

fn read_json(path: &Path) -> Result<Value, Box<dyn Error>> {
    println!("cargo:rerun-if-changed={}", path.display());
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

fn manifest_ids(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other(format!("manifest has no {key} array")))?
        .iter()
        .map(|row| {
            row.get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other(format!("{key} row has no id")).into())
        })
        .collect()
}

fn references(deck: &Value, actions: &Value) -> Result<Vec<Reference>, Box<dyn Error>> {
    let mut result = Vec::new();
    for key in ["builtin", "brand"] {
        let rows = deck
            .pointer(&format!("/keys/{key}"))
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::other(format!("deck manifest has no {key} keys")))?;
        for row in rows {
            result.push(reference(row, key == "brand")?);
        }
    }
    for row in actions
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other("action manifest has no keys"))?
    {
        result.push(reference(row, false)?);
    }
    if result.len() != 111 {
        return Err(
            io::Error::other(format!("expected 111 library rows, found {}", result.len())).into(),
        );
    }
    Ok(result)
}

fn reference(row: &Value, fixed: bool) -> Result<Reference, Box<dyn Error>> {
    let glyph = required(row, "glyph")?;
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(&glyph)
        .to_owned();
    let (field, ink) = if fixed {
        (
            parse_colour(&required(row, "bg")?)?,
            parse_colour(&required(row, "ink")?)?,
        )
    } else {
        let role = row.get("role").and_then(Value::as_str).unwrap_or("blue");
        let field = role_colour(role)?;
        (field, face_ink(field))
    };
    Ok(Reference {
        id,
        glyph,
        field,
        ink,
    })
}

fn required(row: &Value, field: &str) -> Result<String, Box<dyn Error>> {
    row.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("library row has no {field}")).into())
}

fn svg_ids(root: &Path) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let mut result = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.extension().and_then(|value| value.to_str()) == Some("svg") {
            result.insert(
                path.file_stem()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| io::Error::other("non-UTF-8 glyph filename"))?
                    .to_owned(),
            );
        }
    }
    Ok(result)
}

fn set_mismatch(label: &str, expected: &BTreeSet<String>, actual: &BTreeSet<String>) -> io::Error {
    let missing = expected.difference(actual).collect::<Vec<_>>();
    let extra = actual.difference(expected).collect::<Vec<_>>();
    io::Error::other(format!(
        "{label} mismatch; missing {missing:?}; unlisted {extra:?}"
    ))
}

fn render_key_mask(svg: &str, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    encode_gray(size, &render_key_alpha(svg, size)?)
}

fn render_key_alpha(svg: &str, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    let box_size = size / 2;
    let alpha = render_box_alpha(svg, box_size)?;
    let mut key = vec![0; usize::try_from(size * size)?];
    let left = size / 4;
    let top = size.saturating_mul(22) / 144;
    for y in 0..box_size {
        for x in 0..box_size {
            let target = usize::try_from((y + top) * size + x + left)?;
            let source = usize::try_from(y * box_size + x)?;
            let value = alpha
                .get(source)
                .copied()
                .ok_or_else(|| io::Error::other("glyph box source is out of bounds"))?;
            *key.get_mut(target)
                .ok_or_else(|| io::Error::other("glyph box target is out of bounds"))? = value;
        }
    }
    Ok(key)
}

fn render_box_mask(svg: &str, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    encode_gray(size, &render_box_alpha(svg, size)?)
}

fn render_box_alpha(svg: &str, size: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(&snapped_svg(svg, size)?, &options)?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| io::Error::other("glyph pixmap is too large"))?;
    let size_f32 = f32::from(u16::try_from(size)?);
    let scale = size_f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect())
}

fn snapped_svg(svg: &str, size: u32) -> Result<String, Box<dyn Error>> {
    let scale = f32::from(u16::try_from(size)?) / 48.0;
    let numerator = 5 * size;
    let quotient = numerator / 48;
    let remainder = numerator % 48;
    let rounded = quotient + u32::from(remainder > 24 || (remainder == 24 && quotient % 2 == 1));
    let stroke = rounded.max(2);
    let width = f32::from(u16::try_from(stroke)?) / scale;
    let mut result = svg.replace("stroke-width=\"5\"", &format!("stroke-width=\"{width}\""));
    if stroke % 2 == 1 {
        let shift = 0.5 / scale;
        result = result.replace(
            "<g class=\"stroke\"",
            &format!("<g class=\"stroke\" transform=\"translate({shift} {shift})\""),
        );
    }
    Ok(result)
}

fn encode_gray(size: u32, alpha: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut pixmap = tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| io::Error::other("glyph pixmap is too large"))?;
    for (pixel, coverage) in pixmap
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(alpha)
    {
        pixel.copy_from_slice(&[*coverage, *coverage, *coverage, 255]);
    }
    Ok(pixmap.encode_png()?)
}

fn verify_render(id: &str, size: u32, first: &[u8], second: &[u8]) -> io::Result<()> {
    if first != second {
        return Err(io::Error::other(format!(
            "non-deterministic glyph {id} at {size}"
        )));
    }
    let pixmap = tiny_skia::Pixmap::decode_png(first)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if !pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[0] != 0)
    {
        return Err(io::Error::other(format!("empty glyph {id} at {size}")));
    }
    Ok(())
}

fn render_reference(alpha: &[u8], field: [u8; 3], ink: [u8; 3]) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut image = tiny_skia::Pixmap::new(144, 144)
        .ok_or_else(|| io::Error::other("reference pixmap is too large"))?;
    for (index, pixel) in image
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let y = u32::try_from(index / 144)?;
        let x = u32::try_from(index % 144)?;
        let band = y >= 120 || ((114..120).contains(&y) && x % 12 < 6);
        let base = if band { dim(field)? } else { field };
        let coverage = alpha
            .get(index)
            .copied()
            .ok_or_else(|| io::Error::other("reference alpha is out of bounds"))?;
        pixel.copy_from_slice(&[
            blend(base[0], ink[0], coverage)?,
            blend(base[1], ink[1], coverage)?,
            blend(base[2], ink[2], coverage)?,
            255,
        ]);
    }
    Ok(image.encode_png()?)
}

fn dim(colour: [u8; 3]) -> Result<[u8; 3], Box<dyn Error>> {
    Ok([
        u8::try_from((u16::from(colour[0]) * 184 + 127) / 255)?,
        u8::try_from((u16::from(colour[1]) * 184 + 127) / 255)?,
        u8::try_from((u16::from(colour[2]) * 184 + 127) / 255)?,
    ])
}

fn blend(back: u8, front: u8, alpha: u8) -> Result<u8, Box<dyn Error>> {
    Ok(u8::try_from(
        (u16::from(back) * u16::from(255 - alpha) + u16::from(front) * u16::from(alpha) + 127)
            / 255,
    )?)
}

fn role_colour(role: &str) -> Result<[u8; 3], Box<dyn Error>> {
    Ok(match role {
        "red" => [247, 118, 142],
        "green" => [158, 206, 106],
        "blue" => [122, 162, 247],
        "cyan" => [68, 157, 171],
        "magenta" => [173, 142, 230],
        "yellow" => [224, 175, 104],
        "orange" => [235, 146, 123],
        "nav" => [36, 40, 59],
        _ => return Err(io::Error::other(format!("unknown glyph role {role}")).into()),
    })
}

fn parse_colour(value: &str) -> Result<[u8; 3], Box<dyn Error>> {
    let hex = value
        .strip_prefix('#')
        .filter(|value| value.len() == 6)
        .ok_or_else(|| io::Error::other(format!("invalid colour {value}")))?;
    Ok([
        u8::from_str_radix(&hex[0..2], 16)?,
        u8::from_str_radix(&hex[2..4], 16)?,
        u8::from_str_radix(&hex[4..6], 16)?,
    ])
}

fn face_ink(field: [u8; 3]) -> [u8; 3] {
    let luminance =
        u32::from(field[0]) * 299 + u32::from(field[1]) * 587 + u32::from(field[2]) * 114;
    if luminance >= 128_000 {
        [14, 14, 20]
    } else {
        [192, 202, 245]
    }
}

fn write_generated(output: &Path, set: &str, size: u32, id: &str, bytes: &[u8]) -> io::Result<()> {
    write(
        output
            .join(set)
            .join(size.to_string())
            .join(format!("{id}.png")),
        bytes,
    )
}

fn write(path: impl AsRef<Path>, bytes: &[u8]) -> io::Result<()> {
    let path = path.as_ref();
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| io::Error::other("generated path has no parent"))?,
    )?;
    fs::write(path, bytes)
}

fn write_table<'a>(
    output: &Path,
    ids: impl Iterator<Item = &'a String>,
    references: &[Reference],
) -> io::Result<()> {
    let ids = ids.cloned().collect::<Vec<_>>();
    let mut source = String::from("// Generated by build.rs.\n");
    source.push_str("#[expect(clippy::too_many_lines, reason = \"one generated match admits the complete glyph corpus\")]\n");
    source.push_str("pub(crate) fn generated_masks(id: &str) -> Option<GlyphMasks<'static>> { Some(match id {\n");
    for id in &ids {
        writeln!(source, "{id:?} => generated_mask!({id:?}),").map_err(io::Error::other)?;
    }
    source.push_str("_ => return None, }) }\n");
    source.push_str("#[expect(clippy::too_many_lines, reason = \"one generated match admits every library reference\")]\n");
    source.push_str(
        "pub(crate) fn generated_reference(id: &str) -> Option<&'static [u8]> { Some(match id {\n",
    );
    for row in references {
        writeln!(
            source,
            "{:?} => include_bytes!(concat!(env!(\"OUT_DIR\"), \"/glyph-refs/{}.png\")),",
            row.id, row.id
        )
        .map_err(io::Error::other)?;
    }
    source.push_str("_ => return None, }) }\n");
    write(output.join("glyph_table.rs"), source.as_bytes())?;

    let mut test_ids = String::from("pub(crate) const IDS: &[&str] = &[\n");
    for id in &ids {
        writeln!(test_ids, "{id:?},").map_err(io::Error::other)?;
    }
    test_ids.push_str("];\n");
    write(output.join("glyph_ids.rs"), test_ids.as_bytes())
}
