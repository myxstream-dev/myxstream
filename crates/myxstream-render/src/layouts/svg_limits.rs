//! Work bounds for plugin SVG parsing, expansion and rendering.

use std::collections::HashMap;

use myxstream_artwork::admit_embedded_raster;
use myxstream_core::limits::MAX_DECODED_PIXELS;
use resvg::usvg::{Group, ImageKind, Node, roxmltree};

const MAX_NODES: u32 = 20_000;
pub(super) const MAX_EXPANDED_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

pub(super) fn parse(source: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    // roxmltree resolves internal entities with its own loop guard. The
    // parser has no external entity loader.
    roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: MAX_NODES,
        },
    )
}

/// Bound the `<use>` traversal before usvg constructs its expanded XML tree.
/// Definitions themselves are visited too, as usvg expands them eagerly.
pub(super) fn within_xml_expansion(document: &roxmltree::Document<'_>) -> bool {
    let mut ids = HashMap::new();
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node);
        }
    }
    let mut visited = 0;
    let mut image_bytes = 0_usize;
    let mut pending = vec![document.root_element()];
    while let Some(node) = pending.pop() {
        visited += 1;
        let links = node
            .attributes()
            .filter(|attribute| {
                attribute.name() == "href"
                    && matches!(attribute.namespace(), None | Some(XLINK_NAMESPACE))
            })
            .map(|attribute| attribute.value().trim());
        if node.has_tag_name((SVG_NAMESPACE, "use")) {
            pending.extend(
                links
                    .filter_map(|href| ids.get(href.strip_prefix('#')?))
                    .copied(),
            );
        } else {
            if node.has_tag_name((SVG_NAMESPACE, "image"))
                || node.has_tag_name((SVG_NAMESPACE, "feImage"))
            {
                // usvg decodes a data URL before calling the resolver.
                for href in links.filter(|href| {
                    href.get(..5)
                        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
                }) {
                    image_bytes = image_bytes.saturating_add(href.len());
                    if image_bytes > MAX_EXPANDED_IMAGE_BYTES {
                        return false;
                    }
                }
            }
            pending.extend(node.children().filter(roxmltree::Node::is_element));
        }
        if visited + pending.len() > MAX_NODES as usize {
            return false;
        }
    }
    true
}

pub(super) fn within_render_tree(root: &Group) -> bool {
    // Count shared subtrees for each place they can be rendered, including
    // filter images, masks and patterns. Cache only the header measurement.
    let mut budget = RenderBudget {
        nodes: MAX_NODES,
        pixels: MAX_DECODED_PIXELS,
        headers: HashMap::new(),
    };
    budget.visit(root)
}

struct RenderBudget {
    nodes: u32,
    pixels: u64,
    headers: HashMap<*const Vec<u8>, u64>,
}

impl RenderBudget {
    fn visit(&mut self, group: &Group) -> bool {
        for node in group.children() {
            let Some(remaining) = self.nodes.checked_sub(1) else {
                return false;
            };
            self.nodes = remaining;
            match node {
                Node::Group(group) if !self.visit(group) => return false,
                Node::Image(image) if !self.image(image.kind()) => return false,
                _ => {}
            }
            let mut fits = true;
            node.subroots(|root| fits = fits && self.visit(root));
            if !fits {
                return false;
            }
        }
        true
    }

    fn image(&mut self, image: &ImageKind) -> bool {
        let (ImageKind::PNG(bytes) | ImageKind::JPEG(bytes)) = image else {
            return false;
        };
        let pixels = *self
            .headers
            .entry(std::sync::Arc::as_ptr(bytes))
            .or_insert_with(|| admit_embedded_raster(bytes).map_or(u64::MAX, |(_, pixels)| pixels));
        let Some(remaining) = self.pixels.checked_sub(pixels) else {
            return false;
        };
        self.pixels = remaining;
        true
    }
}
