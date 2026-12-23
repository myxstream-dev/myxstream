//! Typed access to the members of a parsed JSON record, and the borrowed
//! tree the canonical writer serialises.
//!
//! **Reading.** [`Fields`] owns one object of the parsed tree. Known members
//! are *taken* out of it, so what remains at the end is exactly the record's
//! unknown members, moved rather than copied. Every failure names
//! the member's path. A type error is a failed load, never a
//! default; `null` means "none" only for an `Optional<T>` member.
//!
//! **Writing.** [`Node`] borrows the model: opaque values (settings, unknown
//! members) are serialised in place, so encoding a document copies none of
//! them. Objects are written with their members sorted by name (the
//! canonical form of `super::json`).

use myxstream_core::values::{
    Asset, ColorOrTheme, Digest, FaceBackground, HexColor, Id, PackageId, PlateColour,
};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Map, Value};

use super::json::{Budget, Canonical};
use super::timestamp::StoredTimestamp;
use super::values::{ExternalText, Int, Text, ThemeToken};
use super::{LoadError, LoadReason, WriteError};

/// A closed string enum with exact stored spellings (`values::string_enum!`).
pub(crate) trait StringEnum: Copy + 'static {
    fn parse_str(text: &str) -> Option<Self>;
    fn spelling(self) -> &'static str;
}

impl<T: StringEnum> FromJson for T {
    fn from_json(value: Value) -> Option<Self> {
        match value {
            Value::String(text) => T::parse_str(&text),
            _ => None,
        }
    }
}

impl<T: StringEnum> ToNode for T {
    fn node(&self) -> Node<'_> {
        Node::Str(self.spelling())
    }
}

/// A value type a stored member can hold.
pub(crate) trait FromJson: Sized {
    /// The value, or `None` when the JSON value is not of this type.
    fn from_json(value: Value) -> Option<Self>;
}

impl FromJson for bool {
    fn from_json(value: Value) -> Option<Self> {
        value.as_bool()
    }
}

impl<const MIN: i64, const MAX: i64> FromJson for Int<MIN, MAX> {
    fn from_json(value: Value) -> Option<Self> {
        // An integer literal only: `as_i64` refuses a fraction or exponent
        // under `arbitrary_precision` (no number coercion).
        value.as_i64().and_then(Self::new)
    }
}

impl<const MAX_CHARS: usize, const RULES: u8> FromJson for Text<MAX_CHARS, RULES> {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(Self::new)
    }
}

impl<const MAX_CHARS: usize> FromJson for ExternalText<MAX_CHARS> {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(Self::new)
    }
}

impl FromJson for ThemeToken {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(Self::new)
    }
}

impl FromJson for Id {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::new(text).ok())
    }
}

impl FromJson for PackageId {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::new(text).ok())
    }
}

impl FromJson for Digest {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::new(text).ok())
    }
}

impl FromJson for Asset {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::new(text).ok())
    }
}

impl FromJson for HexColor {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::parse(&text).ok())
    }
}

impl FromJson for ColorOrTheme {
    fn from_json(value: Value) -> Option<Self> {
        serde_json::from_value(value).ok()
    }
}

impl FromJson for FaceBackground {
    fn from_json(value: Value) -> Option<Self> {
        serde_json::from_value(value).ok()
    }
}

impl FromJson for StoredTimestamp {
    fn from_json(value: Value) -> Option<Self> {
        string(value).and_then(|text| Self::parse(&text))
    }
}

impl FromJson for Map<String, Value> {
    fn from_json(value: Value) -> Option<Self> {
        match value {
            Value::Object(members) => Some(members),
            _ => None,
        }
    }
}

fn string(value: Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// Charges `bytes` of typed decode to the load's budget (`size` past it).
pub(crate) fn charge(budget: &mut Budget, bytes: usize) -> Result<(), LoadError> {
    budget
        .charge(bytes)
        .map_err(|_| LoadError::new(LoadReason::Size))
}

/// Checks an array's length against its bound before any element is
/// converted (a typed element can be far larger
/// than its JSON), then charges the typed vector it becomes. Over the
/// bound is `bounds` at `path`, the failure `validate` reports.
pub(crate) fn bounded<T>(
    budget: &mut Budget,
    items: &[Value],
    max: usize,
    path: &str,
) -> Result<(), LoadError> {
    if items.len() > max {
        return Err(LoadError::at(LoadReason::Bounds, path.to_owned()));
    }
    charge(budget, items.len().saturating_mul(size_of::<T>()))
}

/// Converts each element into a vector allocated for exactly their number,
/// so the charge of [`bounded`] is the real allocation (collecting through
/// `Result` has no size hint and would grow by doubling).
pub(crate) fn map_exact<T>(
    items: Vec<Value>,
    mut convert: impl FnMut(usize, Value) -> Result<T, LoadError>,
) -> Result<Vec<T>, LoadError> {
    let mut out = Vec::with_capacity(items.len());
    for (at, item) in items.into_iter().enumerate() {
        out.push(convert(at, item)?);
    }
    Ok(out)
}

/// The path of member `key` below `path`.
pub(crate) fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// The path of element `index` of the array at `path`.
pub(crate) fn index(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
}

/// One JSON object of a store document being read.
pub(crate) struct Fields {
    members: Map<String, Value>,
    path: String,
}

impl Fields {
    /// The object at `path`.
    pub(crate) fn new(value: Value, path: String) -> Result<Self, LoadError> {
        match value {
            Value::Object(members) => Ok(Self { members, path }),
            _ => Err(LoadError::at(LoadReason::Bounds, path)),
        }
    }

    /// This record's own path.
    pub(crate) fn path_of_record(&self) -> &str {
        &self.path
    }

    /// The path of member `key`.
    pub(crate) fn member_path(&self, key: &str) -> String {
        join(&self.path, key)
    }

    /// A `bounds` failure at member `key`.
    pub(crate) fn invalid(&self, key: &str) -> LoadError {
        LoadError::at(LoadReason::Bounds, self.member_path(key))
    }

    /// Takes member `key` as it is, `None` when absent.
    pub(crate) fn take(&mut self, key: &str) -> Option<Value> {
        self.members.remove(key)
    }

    /// Takes the `Optional<T>` member `key` raw: absent or `null` is none.
    pub(crate) fn take_optional(&mut self, key: &str) -> Option<Value> {
        self.take(key).filter(|value| !value.is_null())
    }

    /// Takes required member `key` raw.
    pub(crate) fn take_required(&mut self, key: &str) -> Result<Value, LoadError> {
        self.take(key).ok_or_else(|| self.invalid(key))
    }

    /// Required member `key` as `T`.
    pub(crate) fn required<T: FromJson>(&mut self, key: &str) -> Result<T, LoadError> {
        let value = self.take_required(key)?;
        T::from_json(value).ok_or_else(|| self.invalid(key))
    }

    /// `Optional<T>` member `key`: absent or `null` is `None`.
    pub(crate) fn optional<T: FromJson>(&mut self, key: &str) -> Result<Option<T>, LoadError> {
        self.take_optional(key)
            .map(|value| T::from_json(value).ok_or_else(|| self.invalid(key)))
            .transpose()
    }

    /// Member `key` with a default for an absent member; `null` is a type
    /// error.
    pub(crate) fn or<T: FromJson>(&mut self, key: &str, default: T) -> Result<T, LoadError> {
        match self.take(key) {
            None => Ok(default),
            Some(value) => T::from_json(value).ok_or_else(|| self.invalid(key)),
        }
    }

    /// Array member `key` (absent is empty), elements still raw.
    pub(crate) fn array_or_empty(&mut self, key: &str) -> Result<Vec<Value>, LoadError> {
        match self.take(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => Ok(items),
            Some(_) => Err(self.invalid(key)),
        }
    }

    /// Object member `key` (absent is empty), members still raw.
    pub(crate) fn object_or_empty(&mut self, key: &str) -> Result<Map<String, Value>, LoadError> {
        match self.take(key) {
            None => Ok(Map::new()),
            Some(Value::Object(members)) => Ok(members),
            Some(_) => Err(self.invalid(key)),
        }
    }

    /// The unknown members: everything not taken.
    pub(crate) fn rest(self) -> Map<String, Value> {
        self.members
    }
}

/// A record whose node is built only when it is written: measuring or writing a document then holds one such
/// record's subtree at a time, not the whole tree.
pub(crate) trait Lazy {
    /// The record's node; `explicit` writes every known member.
    fn build(&self, explicit: bool) -> Result<Node<'_>, WriteError>;
}

/// A borrowed node of the tree the writer serialises.
pub(crate) enum Node<'a> {
    Bool(bool),
    Int(i64),
    Str(&'a str),
    Owned(String),
    /// An opaque value, written canonically.
    Raw(&'a Value),
    /// Owned catalogue metadata, written canonically.
    Metadata(Value),
    /// A strictly parsed stored fragment whose original spelling is retained.
    Retained(&'a serde_json::value::RawValue),
    Array(Vec<Node<'a>>),
    Object(Vec<(&'a str, Node<'a>)>),
    ObjectWithRawKeys(Vec<(&'a str, Option<&'a str>, Node<'a>)>),
    /// A record built when written: the record, and whether explicit.
    Lazy(&'a dyn Lazy, bool),
}

impl std::fmt::Debug for Node<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bool(value) => value.fmt(formatter),
            Self::Int(value) => value.fmt(formatter),
            Self::Str(text) => text.fmt(formatter),
            Self::Owned(text) => text.fmt(formatter),
            Self::Raw(value) => value.fmt(formatter),
            Self::Metadata(value) => value.fmt(formatter),
            Self::Retained(_) => formatter.write_str("<retained stored value>"),
            Self::Array(items) => formatter.debug_list().entries(items).finish(),
            Self::Object(members) => formatter.debug_list().entries(members).finish(),
            Self::ObjectWithRawKeys(_) => formatter.write_str("<object with retained keys>"),
            Self::Lazy(..) => formatter.write_str("<lazy record>"),
        }
    }
}

static NULL: Value = Value::Null;

impl Node<'_> {
    pub(crate) fn null() -> Self {
        Self::Raw(&NULL)
    }
}

impl Serialize for Node<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Str(text) => serializer.serialize_str(text),
            Self::Owned(text) => serializer.serialize_str(text),
            Self::Raw(value) => Canonical(value).serialize(serializer),
            Self::Metadata(value) => Canonical(value).serialize(serializer),
            Self::Retained(value) => value.serialize(serializer),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Lazy(record, explicit) => record
                .build(*explicit)
                .map_err(serde::ser::Error::custom)?
                .serialize(serializer),
            Self::ObjectWithRawKeys(members) => {
                let mut sorted: Vec<_> = members.iter().collect();
                sorted.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
                let mut bytes = vec![b'{'];
                for (index, (name, key, member)) in sorted.into_iter().enumerate() {
                    if index > 0 {
                        bytes.push(b',');
                    }
                    if let Some(key) = key {
                        bytes.extend_from_slice(key.as_bytes());
                    } else {
                        serde_json::to_writer(&mut bytes, name)
                            .map_err(serde::ser::Error::custom)?;
                    }
                    bytes.push(b':');
                    serde_json::to_writer(&mut bytes, member).map_err(serde::ser::Error::custom)?;
                }
                bytes.push(b'}');
                let text = String::from_utf8(bytes).map_err(serde::ser::Error::custom)?;
                serde_json::value::RawValue::from_string(text)
                    .map_err(serde::ser::Error::custom)?
                    .serialize(serializer)
            }
            Self::Object(members) => {
                let mut sorted: Vec<&(&str, Node<'_>)> = members.iter().collect();
                sorted.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
                let mut map = serializer.serialize_map(Some(sorted.len()))?;
                for (name, member) in sorted {
                    map.serialize_entry(name, member)?;
                }
                map.end()
            }
        }
    }
}

/// Builds one record's object: known members, then its unknown members.
pub(crate) struct Obj<'a> {
    members: Vec<(&'a str, Node<'a>)>,
}

impl<'a> Obj<'a> {
    pub(crate) fn new() -> Self {
        Self {
            members: Vec::new(),
        }
    }

    /// Adds known member `key`.
    pub(crate) fn put(&mut self, key: &'a str, node: Node<'a>) {
        self.members.push((key, node));
    }

    /// Adds known member `key` unless it equals its default (the canonical
    /// form leaves defaults out: they apply to absent members).
    pub(crate) fn put_unless(&mut self, is_default: bool, key: &'a str, node: Node<'a>) {
        if !is_default {
            self.put(key, node);
        }
    }

    /// Adds the unknown members and finishes the object.
    ///
    /// # Errors
    ///
    /// [`WriteError::Invalid`] (`bounds` at `path`) when an unknown member
    /// has a known member's name: unknown members never override known
    /// fields.
    pub(crate) fn finish(
        mut self,
        extra: &'a Map<String, Value>,
        known: &[&str],
        path: &str,
    ) -> Result<Node<'a>, WriteError> {
        if extra.keys().any(|key| known.contains(&key.as_str())) {
            return Err(WriteError::Invalid(LoadError::at(
                LoadReason::Bounds,
                path.to_owned(),
            )));
        }
        self.members.extend(
            extra
                .iter()
                .map(|(key, value)| (key.as_str(), Node::Raw(value))),
        );
        Ok(Node::Object(self.members))
    }
}

/// Writes a value type as a node.
pub(crate) trait ToNode {
    fn node(&self) -> Node<'_>;
}

impl<const MIN: i64, const MAX: i64> ToNode for Int<MIN, MAX> {
    fn node(&self) -> Node<'_> {
        Node::Int(self.get())
    }
}

impl<const MAX_CHARS: usize, const RULES: u8> ToNode for Text<MAX_CHARS, RULES> {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl<const MAX_CHARS: usize> ToNode for ExternalText<MAX_CHARS> {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for ThemeToken {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for Id {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for PackageId {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for Digest {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for Asset {
    fn node(&self) -> Node<'_> {
        Node::Str(self.as_str())
    }
}

impl ToNode for HexColor {
    fn node(&self) -> Node<'_> {
        Node::Owned(self.to_string())
    }
}

impl ToNode for ColorOrTheme {
    fn node(&self) -> Node<'_> {
        match self {
            Self::Theme => Node::Str(""),
            Self::Hex(color) => color.node(),
            Self::Role(role) => Node::Object(vec![("role", Node::Str(role.as_str()))]),
        }
    }
}

impl ToNode for FaceBackground {
    fn node(&self) -> Node<'_> {
        match self {
            Self::Legacy(colour) => colour.node(),
            Self::Themed => Node::Str("themed"),
            Self::Transparent => Node::Str("transparent"),
            Self::Plate(colour) => {
                let colour = match colour {
                    PlateColour::Custom(hex) => hex.node(),
                    PlateColour::Role(role) => {
                        Node::Object(vec![("role", Node::Str(role.as_str()))])
                    }
                };
                Node::Object(vec![("plate", colour)])
            }
        }
    }
}

impl ToNode for StoredTimestamp {
    fn node(&self) -> Node<'_> {
        Node::Owned(self.to_string())
    }
}

impl ToNode for Map<String, Value> {
    fn node(&self) -> Node<'_> {
        Node::Object(
            self.iter()
                .map(|(key, value)| (key.as_str(), Node::Raw(value)))
                .collect(),
        )
    }
}

/// The canonical compact encoding of a node, without a final newline.
pub(crate) fn node_to_vec(node: &Node<'_>) -> Result<Vec<u8>, WriteError> {
    serde_json::to_vec(node).map_err(|_| WriteError::Encoding)
}

/// The length of a node's canonical compact encoding.
pub(crate) fn node_len(node: &Node<'_>) -> usize {
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, node) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Checks that every value of `node`, placed at `level`, is within the
/// 128-level bound with every number finite, building each lazy record
/// (one at a time) so its own failures surface here, before serialising.
///
/// # Errors
///
/// A lazy record's [`WriteError`]; `bounds` past 128 levels or for a
/// non-finite number.
pub(crate) fn check_tree(node: &Node<'_>, level: usize) -> Result<(), WriteError> {
    let refused = || WriteError::Invalid(LoadError::new(LoadReason::Bounds));
    if level > super::json::MAX_NESTING {
        return Err(refused());
    }
    match node {
        Node::Metadata(value) => check_tree(&Node::Raw(value), level),
        Node::Raw(value) => {
            if super::json::admissible(value, level, super::json::MAX_NESTING) {
                Ok(())
            } else {
                Err(refused())
            }
        }
        Node::Array(items) => items
            .iter()
            .try_for_each(|item| check_tree(item, level + 1)),
        Node::ObjectWithRawKeys(members) => members
            .iter()
            .try_for_each(|(_, _, member)| check_tree(member, level + 1)),
        Node::Object(members) => members
            .iter()
            .try_for_each(|(_, member)| check_tree(member, level + 1)),
        Node::Lazy(record, explicit) => check_tree(&record.build(*explicit)?, level),
        Node::Bool(_) | Node::Int(_) | Node::Str(_) | Node::Owned(_) | Node::Retained(_) => Ok(()),
    }
}

/// A store document's bytes: the canonical encoding and a final newline.
///
/// # Errors
///
/// [`WriteError::Invalid`] (`bounds`) when an opaque value would take the
/// document past 128 levels or holds a non-finite number (a model can hold
/// values no reader produced); [`WriteError::TooLarge`] over `max_bytes`.
pub(crate) fn document_bytes(node: &Node<'_>, max_bytes: usize) -> Result<Vec<u8>, WriteError> {
    check_tree(node, 1)?;
    let mut bytes = node_to_vec(node)?;
    bytes.push(b'\n');
    if bytes.len() > max_bytes {
        return Err(WriteError::TooLarge);
    }
    Ok(bytes)
}

/// Writes a tree whose changed portion has already passed `check_tree` and
/// whose unchanged portion came from an admitted catalog.
pub(crate) fn document_bytes_admitted(
    node: &Node<'_>,
    max_bytes: usize,
) -> Result<Vec<u8>, WriteError> {
    let mut bytes = node_to_vec(node)?;
    bytes.push(b'\n');
    if bytes.len() > max_bytes {
        return Err(WriteError::TooLarge);
    }
    Ok(bytes)
}
