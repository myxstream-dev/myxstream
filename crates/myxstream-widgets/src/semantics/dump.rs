//! Layout dump encoding and test inventory extraction.

use serde::Serialize;
use serde_json::{Map, Value};

use super::{
    Bounds, Node, Role, SemanticTree, SemanticValue, Semantics, WindowInfo, round_dump_decimal,
};

fn round3(value: f64) -> f64 {
    round_dump_decimal(value, 3)
}

/// Builds the dump envelope for one window.
#[must_use]
pub fn dump_json(tree: &SemanticTree, window: &WindowInfo) -> Value {
    let mut envelope = Map::new();
    envelope.insert("bootNs".to_owned(), Value::from(window.boot_ns));
    let mut entry = Map::new();
    entry.insert("title".to_owned(), Value::from(window.title.as_str()));
    entry.insert("width".to_owned(), Value::from(window.width));
    entry.insert("height".to_owned(), Value::from(window.height));
    entry.insert(
        "devicePixelRatio".to_owned(),
        Value::from(window.device_pixel_ratio),
    );
    entry.insert("color".to_owned(), Value::from(window.color.hex_argb()));
    let root = tree
        .roots
        .split_first()
        .map_or(Value::Null, |(root, overlays)| {
            let mut root = node_json(root);
            if !overlays.is_empty()
                && let Some(object) = root.as_object_mut()
            {
                let overlay = node_json(&overlay_node(window, overlays));
                if let Some(Value::Array(children)) = object.get_mut("children") {
                    children.push(overlay);
                } else {
                    object.insert("children".to_owned(), Value::Array(vec![overlay]));
                }
            }
            root
        });
    entry.insert("tree".to_owned(), root);
    envelope.insert(
        "windows".to_owned(),
        Value::Array(vec![Value::Object(entry)]),
    );
    Value::Object(envelope)
}

/// The `QQuickOverlay`: the last child of the window's root item, covering
/// the window above everything (z 1000001) and grouping every popup beneath it.
fn overlay_node(window: &WindowInfo, overlays: &[Node]) -> Node {
    let mut semantics = Semantics::new("QQuickOverlay", Role::Group);
    semantics.state.z = 1_000_001.0;
    Node {
        semantics,
        bounds: Bounds {
            x: 0.0,
            y: 0.0,
            w: f64::from(window.width),
            h: f64::from(window.height),
        },
        // clone: the dump owns its copy; the tree stays with the caller.
        children: overlays.to_vec(),
    }
}

/// One node in the dump's item shape and key order.
#[must_use]
pub fn node_json(node: &Node) -> Value {
    let state = &node.semantics.state;
    let mut object = Map::new();
    object.insert(
        "type".to_owned(),
        Value::from(node.semantics.component_type),
    );
    object.insert(
        "objectName".to_owned(),
        node.semantics
            .object_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or(Value::Null, Value::from),
    );
    object.insert("x".to_owned(), Value::from(node.bounds.x));
    object.insert("y".to_owned(), Value::from(node.bounds.y));
    object.insert("w".to_owned(), Value::from(node.bounds.w));
    object.insert("h".to_owned(), Value::from(node.bounds.h));
    object.insert("z".to_owned(), Value::from(state.z));
    object.insert("opacity".to_owned(), Value::from(round3(state.opacity)));
    object.insert("enabled".to_owned(), Value::from(state.enabled));
    object.insert("activeFocus".to_owned(), Value::from(state.active_focus));
    object.insert("clip".to_owned(), Value::from(state.clip));
    // `_TEXT_PROPS` then `_STYLE_PROPS`, each omitted when absent or "".
    let texts = [
        ("text", &state.text),
        ("title", &state.title),
        ("placeholderText", &state.placeholder),
        ("label", &state.label),
        ("displayText", &state.display_text),
    ];
    for (key, value) in texts {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            object.insert(key.to_owned(), Value::from(value));
        }
    }
    if let Some(color) = state.color {
        object.insert("color".to_owned(), Value::from(color.hex_argb()));
    }
    if let Some(source) = state.source.as_deref().filter(|source| !source.is_empty()) {
        object.insert("source".to_owned(), Value::from(source));
    }
    if let Some(font) = &state.font {
        insert_serialized(&mut object, "font", font);
    }
    match &state.value {
        Some(SemanticValue::Number(number)) => {
            object.insert("value".to_owned(), Value::from(*number));
        }
        Some(SemanticValue::Text(text)) if !text.is_empty() => {
            object.insert("value".to_owned(), Value::from(text.as_str()));
        }
        Some(SemanticValue::Text(_)) | None => {}
    }
    insert_some(&mut object, "from", state.from.map(Value::from));
    insert_some(&mut object, "to", state.to.map(Value::from));
    insert_some(&mut object, "checked", state.checked.map(Value::from));
    insert_some(&mut object, "down", state.down.map(Value::from));
    insert_some(
        &mut object,
        "highlighted",
        state.highlighted.map(Value::from),
    );
    insert_some(
        &mut object,
        "currentIndex",
        state.current_index.map(Value::from),
    );
    insert_some(&mut object, "count", state.count.map(Value::from));
    insert_some(&mut object, "radius", state.radius.map(Value::from));
    insert_some(
        &mut object,
        "preview",
        state
            .preview
            .map(|present| Value::from(if present { "present" } else { "none" })),
    );
    if !node.children.is_empty() {
        object.insert(
            "children".to_owned(),
            Value::Array(node.children.iter().map(node_json).collect()),
        );
    }
    Value::Object(object)
}

fn insert_some(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), value);
    }
}

fn insert_serialized<T: Serialize>(object: &mut Map<String, Value>, key: &str, value: &T) {
    // Serialising a plain derived struct into a `Value` cannot fail.
    if let Ok(value) = serde_json::to_value(value) {
        object.insert(key.to_owned(), value);
    }
}

/// Flattens a semantic tree into `ui-diff` elements for tier comparisons.
///
/// The tree is serialised exactly as a layout dump and read back through the
/// same `ui-diff` rules as a captured dump, so both sides of a comparison are
/// normalised identically.
///
/// # Errors
///
/// Returns an error when the tree is empty or a `data:image` source in it is
/// not a decodable image.
#[cfg(any(test, feature = "test-support"))]
pub fn inventory(
    tree: &SemanticTree,
    window: &WindowInfo,
) -> Result<crate::test_support::Inventory, crate::test_support::TestSupportError> {
    crate::test_support::inventory_from_layout(&dump_json(tree, window), None)
}
