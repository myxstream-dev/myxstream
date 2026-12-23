//! Bounded, syntax-preserving TOML documents.
//!
//! A [`TomlDocument`] is parsed from bytes under a byte cap and the
//! structured-nesting limit, keeps every member it does not know (by value
//! and native TOML type), and is changed only through in-place writers that
//! keep comments, whitespace and key order. The codecs of the individual
//! TOML stores read their known members through [`TomlTable`] and write them
//! through [`TomlDocument::set`] and [`TomlDocument::remove`].
//!
//! The layer is pure: it turns bytes into a document and back. Locks,
//! staging and publication belong to the atomic store primitives; every
//! writer rereads its file under the store lock before it mutates.
//!
//! A loaded document must re-serialise to its own bytes. The one accepted
//! normalisation is line endings: CRLF becomes LF on the next write, except
//! inside multi-line strings, whose raw text is kept verbatim. Any other
//! layout this editor cannot reproduce (for example dotted keys split by
//! another key) fails the load with `syntax`.

use std::fmt;

use toml_edit::{
    Array, ArrayOfTables, Decor, DocumentMut, InlineTable, Item, Key, RawString, Table, TableLike,
    Value,
};

mod edit;
mod json_size;
mod prescan;

pub use edit::{TomlTableMut, TomlTablesMut};
pub use json_size::{json_f64_size, json_i64_size, json_string_size};
pub use prescan::count_items;

/// Maximum structured nesting of any store document, unknown members
/// included.
///
/// The root table is level 1 and every member is one level below its
/// container; a scalar counts as a level (the `JsonObject` rule).
///
/// The parser adds two stricter bounds, both reported as `syntax`: at most
/// 80 arrays and inline tables nested inside one value, and at most 80
/// keys in one dotted key or table header.
pub const MAX_NESTING: usize = 128;

/// The root member every store document carries.
const SCHEMA_VERSION: &str = "schema_version";

/// The only accepted `schema_version`.
const SUPPORTED_VERSION: i64 = 1;

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Why a TOML document failed its load: the subset of `StoreStatus.reason`
/// a document can produce on its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum LoadReason {
    /// Not UTF-8 without a BOM, not TOML, TOML syntax outside version 1.0,
    /// over a parser nesting bound, or a layout this editor cannot write
    /// back.
    Syntax,
    /// `schema_version` is absent or is not the integer 1.
    Version,
    /// The file is over its byte cap or its item budget.
    Size,
    /// A known member has the wrong type or value, or the document nests
    /// deeper than [`MAX_NESTING`].
    Bounds,
    /// A uniqueness or exclusivity rule of the store's codec is broken
    /// (duplicate ids, two claims on one exclusive value).
    Identity,
    /// A reference of the store's codec does not resolve.
    Reference,
}

impl fmt::Display for LoadReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syntax => "syntax",
            Self::Version => "version",
            Self::Size => "size",
            Self::Bounds => "bounds",
            Self::Identity => "identity",
            Self::Reference => "reference",
        })
    }
}

/// A failed TOML load. It never carries file contents: the path names only
/// known members, so it is safe to log.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("TOML document failed its load ({reason}){}", path_suffix(.path.as_deref()))]
pub struct TomlLoadError {
    reason: LoadReason,
    path: Option<String>,
}

fn path_suffix(path: Option<&str>) -> String {
    path.map_or_else(String::new, |path| format!(" at `{path}`"))
}

impl TomlLoadError {
    fn new(reason: LoadReason) -> Self {
        Self { reason, path: None }
    }

    fn at(reason: LoadReason, path: String) -> Self {
        Self {
            reason,
            path: Some(path),
        }
    }

    /// A failure a store codec found at `path`, the dotted path of a known
    /// member (array elements as `name[index]`). Codecs build paths only
    /// from known member names and indexes, never from file contents.
    #[must_use]
    pub fn at_path(reason: LoadReason, path: impl Into<String>) -> Self {
        Self::at(reason, path.into())
    }

    /// The `StoreStatus.reason` of this failure.
    #[must_use]
    pub fn reason(&self) -> LoadReason {
        self.reason
    }

    /// The dotted path of the known member that failed, if one did.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}

/// A write that cannot be serialised without breaking a store-document rule. The
/// caller reports it and leaves the file on disk unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum TomlWriteError {
    /// The edited document would not be TOML 1.0. Unreachable through this
    /// layer's writers; kept so a write fails closed rather than emitting it.
    #[error("the edited document is not TOML 1.0")]
    InvalidSyntax,
    /// The serialised document is over its byte cap or its item budget.
    #[error("the serialised document is over its byte cap or item budget")]
    TooLarge,
    /// The document nests deeper than [`MAX_NESTING`].
    #[error("the document nests deeper than the structured-nesting limit")]
    TooDeep,
    /// A table on the member's path, or the member itself, is not of the
    /// kind the writer needs; replacing it would discard data.
    #[error("a member on the write path has an incompatible TOML type")]
    TypeConflict,
    /// An array edit named an element that does not exist, or the same
    /// element twice.
    #[error("an array edit names a missing or repeated element")]
    InvalidPlan,
}

/// A scalar a known-member writer stores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TomlScalar<'a> {
    /// A TOML boolean.
    Bool(bool),
    /// A TOML integer.
    Integer(i64),
    /// A TOML float. Writing a non-finite value is refused
    /// ([`TomlWriteError::TypeConflict`]); store numbers are finite.
    Float(f64),
    /// A TOML basic string.
    String(&'a str),
}

impl TomlScalar<'_> {
    /// Whether `value` already holds this scalar. A float matches an equal
    /// float or an integer of the same value, so a hand-written `volume = 1`
    /// is not rewritten as `1.0` (the integer-for-number rule of
    /// [`TomlTable::get_float`]).
    fn matches(self, value: &Value) -> bool {
        match self {
            Self::Bool(expected) => value.as_bool() == Some(expected),
            Self::Integer(expected) => value.as_integer() == Some(expected),
            Self::Float(expected) => number_of(value) == Some(expected),
            Self::String(expected) => value.as_str() == Some(expected),
        }
    }

    fn to_value(self) -> Result<Value, TomlWriteError> {
        Ok(match self {
            Self::Bool(value) => Value::from(value),
            Self::Integer(value) => Value::from(value),
            Self::Float(value) if value.is_finite() => Value::from(value),
            Self::Float(_) => return Err(TomlWriteError::TypeConflict),
            Self::String(value) => Value::from(value),
        })
    }
}

/// The largest integer a store number field accepts: every integer up to
/// 2^53 converts to `f64` exactly.
const MAX_EXACT_INTEGER: i64 = 1 << 53;

/// A TOML float or integer as a finite `f64`, `None` for anything else
/// (including `nan`, `inf` and an integer that `f64` cannot hold exactly).
fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Float(float) => Some(*float.value()).filter(|number| number.is_finite()),
        Value::Integer(integer) => {
            let integer = *integer.value();
            #[expect(
                clippy::cast_precision_loss,
                reason = "the range check keeps the integer within f64's exact range"
            )]
            let number = integer as f64;
            (-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER)
                .contains(&integer)
                .then_some(number)
        }
        _ => None,
    }
}

/// A parsed or new TOML store document.
#[derive(Clone, Debug)]
pub struct TomlDocument {
    doc: DocumentMut,
    max_bytes: usize,
    max_items: usize,
}

impl TomlDocument {
    /// Parses a store document under `max_bytes` (the file's cap),
    /// with no item budget beyond the one the byte cap implies. For small
    /// stores (`app.toml`, 64 KiB).
    ///
    /// # Errors
    ///
    /// As [`Self::parse_with_items`].
    pub fn parse(bytes: &[u8], max_bytes: usize) -> Result<Self, TomlLoadError> {
        Self::parse_with_items(bytes, max_bytes, usize::MAX)
    }

    /// Parses a store document under `max_bytes` and the item budget
    /// `max_items` ([`count_items`]), which bounds the memory of
    /// the document tree before it is built.
    ///
    /// Checks run in this order: size, encoding, item budget (`size`), TOML
    /// 1.0 syntax, nesting, `schema_version`, then that the document
    /// re-serialises to its own bytes (up to line endings and a missing
    /// final newline). Unknown members are kept.
    ///
    /// # Errors
    ///
    /// [`TomlLoadError`] with the first failing [`LoadReason`].
    pub fn parse_with_items(
        bytes: &[u8],
        max_bytes: usize,
        max_items: usize,
    ) -> Result<Self, TomlLoadError> {
        if bytes.len() > max_bytes {
            return Err(TomlLoadError::new(LoadReason::Size));
        }
        if bytes.starts_with(UTF8_BOM) {
            return Err(TomlLoadError::new(LoadReason::Syntax));
        }
        let text =
            std::str::from_utf8(bytes).map_err(|_| TomlLoadError::new(LoadReason::Syntax))?;
        if max_items != usize::MAX && count_items(text) > max_items {
            return Err(TomlLoadError::new(LoadReason::Size));
        }
        let doc: DocumentMut = text
            .parse()
            .map_err(|_| TomlLoadError::new(LoadReason::Syntax))?;
        check_tree(doc.as_table()).map_err(|violation| {
            TomlLoadError::new(match violation {
                Violation::Syntax => LoadReason::Syntax,
                Violation::Depth => LoadReason::Bounds,
            })
        })?;
        check_schema_version(doc.as_table())?;
        if !reproduces(&doc, text) {
            return Err(TomlLoadError::new(LoadReason::Syntax));
        }
        Ok(Self {
            doc,
            max_bytes,
            max_items,
        })
    }

    /// A new document holding only `schema_version = 1`, for a file that
    /// does not exist yet. Members are written in the order they are set.
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        Self::new_with_items(max_bytes, usize::MAX)
    }

    /// [`Self::new`] for a store with an item budget.
    #[must_use]
    pub fn new_with_items(max_bytes: usize, max_items: usize) -> Self {
        let mut doc = DocumentMut::new();
        doc.insert(SCHEMA_VERSION, Item::Value(Value::from(SUPPORTED_VERSION)));
        Self {
            doc,
            max_bytes,
            max_items,
        }
    }

    /// The root table, for reading known members.
    #[must_use]
    pub fn root(&self) -> TomlTable<'_> {
        TomlTable {
            table: self.doc.as_table(),
            path: String::new(),
        }
    }

    /// Sets the known member `key` in the table at `tables` (a path of known
    /// table names from the root) to `value`.
    ///
    /// An existing value keeps its comments and spacing; a missing member is
    /// appended to its table. A missing table is created as a standard
    /// `[table]` at the end of the file (inside an inline table when its
    /// parent is inline); comments that ended the file stay above it, where
    /// they were. Returns whether the document changed, so a no-op update is
    /// not written.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if a table on the path or the member
    /// itself is not of a compatible kind. The document is then unchanged.
    pub fn set(
        &mut self,
        tables: &[&str],
        key: &str,
        value: TomlScalar<'_>,
    ) -> Result<bool, TomlWriteError> {
        if !path_is_writable(self.doc.as_table(), tables, key) {
            return Err(TomlWriteError::TypeConflict);
        }
        // A non-finite float fails here, before anything on the path changes.
        value.to_value()?;
        let mut placement = Placement {
            next_position: max_position(self.doc.as_table()).saturating_add(1),
            created_header: false,
        };
        let mut container = Container::Table(self.doc.as_table_mut());
        for (index, name) in tables.iter().enumerate() {
            let last = index + 1 == tables.len();
            container = container.child_or_create(name, last, &mut placement)?;
        }
        let changed = container.set(key, value)?;
        if placement.created_header {
            self.keep_trailing_above(tables);
        }
        Ok(changed)
    }

    /// The new header table at `tables` renders last, after the document's
    /// trailing text; move trailing comments into its prefix so they stay
    /// where they were in the file.
    fn keep_trailing_above(&mut self, tables: &[&str]) {
        let trailing = match self.doc.trailing().as_str() {
            Some(text) if text.contains('#') => text.to_owned(),
            _ => return,
        };
        let header: Vec<Segment> = tables
            .iter()
            .map(|name| Segment::Key((*name).to_owned()))
            .collect();
        if let Some(table) = table_at_mut(self.doc.as_table_mut(), &header) {
            table.decor_mut().set_prefix(format!("{trailing}\n"));
            self.doc.set_trailing("");
        }
    }

    /// Removes the known member `key` from the table at `tables`. Comment
    /// lines above it, and a comment after its value, stay where they were:
    /// they move to the next line of the file (the next member, the next
    /// table header, or the end of the file). Returns whether the document
    /// changed.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if a table on the path is not a
    /// table or the member is a table.
    pub fn remove(&mut self, tables: &[&str], key: &str) -> Result<bool, TomlWriteError> {
        let Some(removal) = locate_removal(self.doc.as_table(), tables, key)? else {
            return Ok(false);
        };
        let mut container = Container::Table(self.doc.as_table_mut());
        for name in tables {
            match container.child(name)? {
                Some(child) => container = child,
                None => return Ok(false),
            }
        }
        if !container.remove(key)? {
            return Ok(false);
        }
        if let Some(comments) = removal.comments {
            self.keep_comments(&removal.header, removal.index, &comments);
        }
        Ok(true)
    }

    /// Prepends `comments` to whatever now renders where the removed member
    /// was: entry `index` of its header table's body, else the next header
    /// table in render order, else the document's trailing text.
    fn keep_comments(&mut self, header: &[Segment], index: usize, comments: &str) {
        let root = self.doc.as_table_mut();
        if let Some(table) = table_at_mut(root, header) {
            let next_entry: Option<Vec<String>> = table
                .get_values()
                .get(index)
                .map(|(keys, _)| keys.iter().map(|key| key.get().to_owned()).collect());
            if let Some(names) = next_entry {
                prefix_body_key(table, &names, comments);
                return;
            }
        }
        let order = render_order(self.doc.as_table());
        let next = order
            .iter()
            .position(|entry| entry.path == header)
            .and_then(|at| order.into_iter().skip(at + 1).find(|entry| entry.rendered))
            .map(|entry| entry.path);
        if let Some(table) = next.and_then(|path| table_at_mut(self.doc.as_table_mut(), &path)) {
            prepend(table.decor_mut(), comments, "\n");
        } else {
            let trailing = self.doc.trailing().as_str().unwrap_or_default().to_owned();
            self.doc.set_trailing(format!("{comments}{trailing}"));
        }
    }

    /// Edits the document in place through a [`TomlTableMut`] of its root:
    /// nested tables and arrays of tables, at any depth (see
    /// [`TomlTableMut`]). After `change` returns `Ok`, comments of removed
    /// tables are placed and the layout is checked to parse back to the
    /// edited structure (renumbering tables if an edit reordered array
    /// elements).
    ///
    /// The document is not staged: on an error it may hold part of the
    /// change, so the caller discards it (and rereads the file) or edits a
    /// copy. Codecs avoid that by validating the new state before they edit.
    ///
    /// # Errors
    ///
    /// The error of `change`, or [`TomlWriteError::InvalidSyntax`] if the
    /// edited structure cannot be laid out (not reachable through
    /// [`TomlTableMut`]).
    pub fn edit<T, E>(
        &mut self,
        change: impl FnOnce(&mut TomlTableMut<'_>) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<TomlWriteError>,
    {
        let mut log = edit::EditLog::default();
        let result = {
            let mut root = TomlTableMut::root(self.doc.as_table_mut(), &mut log);
            change(&mut root)?
        };
        edit::finish(&mut self.doc, log)?;
        Ok(result)
    }

    /// Serialises the document, ending with a newline.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TooDeep`] or [`TomlWriteError::TooLarge`] when a
    /// limit would be broken.
    pub fn to_bytes(&self) -> Result<Vec<u8>, TomlWriteError> {
        check_tree(self.doc.as_table()).map_err(|violation| match violation {
            Violation::Syntax => TomlWriteError::InvalidSyntax,
            Violation::Depth => TomlWriteError::TooDeep,
        })?;
        let mut rendered = Bounded::new(self.max_bytes);
        fmt::Write::write_fmt(&mut rendered, format_args!("{}", self.doc))
            .map_err(|_| TomlWriteError::TooLarge)?;
        let mut rendered = rendered.text;
        if !rendered.is_empty() && !rendered.ends_with('\n') {
            rendered.push('\n');
        }
        if rendered.len() > self.max_bytes
            || (self.max_items != usize::MAX && count_items(&rendered) > self.max_items)
        {
            return Err(TomlWriteError::TooLarge);
        }
        Ok(rendered.into_bytes())
    }
}

/// A text buffer that refuses to grow past its cap, so rendering an
/// oversized document stops at the cap instead of allocating the whole
/// rendering (the per-write memory bound of the large stores).
struct Bounded {
    text: String,
    max_bytes: usize,
}

impl Bounded {
    fn new(max_bytes: usize) -> Self {
        Self {
            text: String::new(),
            max_bytes,
        }
    }
}

impl fmt::Write for Bounded {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        if self.text.len().saturating_add(part.len()) > self.max_bytes {
            return Err(fmt::Error);
        }
        self.text.push_str(part);
        Ok(())
    }
}

/// A read-only view of one table (standard, dotted or inline), for typed
/// access to its known members.
pub struct TomlTable<'a> {
    table: &'a dyn TableLike,
    path: String,
}

impl fmt::Debug for TomlTable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TomlTable")
            .field("path", &self.path)
            .field("len", &self.table.len())
            .finish_non_exhaustive()
    }
}

impl<'a> TomlTable<'a> {
    /// The dotted path of the known member `key` in this table.
    fn member_path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    /// A `bounds` load failure for the known member `key`, for codecs whose
    /// own value rules (ranges, enums) reject a well-typed value.
    #[must_use]
    pub fn invalid(&self, key: &str) -> TomlLoadError {
        TomlLoadError::at(LoadReason::Bounds, self.member_path(key))
    }

    fn value(&self, key: &str) -> Result<Option<&'a Value>, TomlLoadError> {
        match self.table.get(key) {
            None => Ok(None),
            Some(Item::Value(value)) => Ok(Some(value)),
            Some(_) => Err(self.invalid(key)),
        }
    }

    /// The boolean member `key`, `None` when absent.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not a boolean.
    pub fn get_bool(&self, key: &str) -> Result<Option<bool>, TomlLoadError> {
        self.value(key)?
            .map(|value| value.as_bool().ok_or_else(|| self.invalid(key)))
            .transpose()
    }

    /// A boolean from an unknown compatibility member. Missing and
    /// differently typed values both project as absent and remain preserved.
    #[must_use]
    pub fn unknown_bool(&self, key: &str) -> Option<bool> {
        self.table
            .get(key)
            .and_then(Item::as_value)
            .and_then(Value::as_bool)
    }

    /// The integer member `key`, `None` when absent.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not an integer.
    pub fn get_integer(&self, key: &str) -> Result<Option<i64>, TomlLoadError> {
        self.value(key)?
            .map(|value| value.as_integer().ok_or_else(|| self.invalid(key)))
            .transpose()
    }

    /// The string member `key`, `None` when absent.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not a string.
    pub fn get_str(&self, key: &str) -> Result<Option<&'a str>, TomlLoadError> {
        self.value(key)?
            .map(|value| value.as_str().ok_or_else(|| self.invalid(key)))
            .transpose()
    }

    /// The table member `key` (standard, dotted or inline), `None` when
    /// absent.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not a table.
    pub fn get_table(&self, key: &str) -> Result<Option<TomlTable<'a>>, TomlLoadError> {
        let table: &'a dyn TableLike = match self.table.get(key) {
            None => return Ok(None),
            Some(Item::Table(table)) => table,
            Some(Item::Value(Value::InlineTable(table))) => table,
            Some(_) => return Err(self.invalid(key)),
        };
        Ok(Some(TomlTable {
            table,
            path: self.member_path(key),
        }))
    }

    /// The dotted path of this table from the document root (`""` for the
    /// root; array elements as `name[index]`).
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// A failure with `reason` at the known member `key` of this table.
    #[must_use]
    pub fn fault(&self, reason: LoadReason, key: &str) -> TomlLoadError {
        TomlLoadError::at(reason, self.member_path(key))
    }

    /// A failure with `reason` at this table itself.
    #[must_use]
    pub fn fault_here(&self, reason: LoadReason) -> TomlLoadError {
        // clone: the error owns its path.
        TomlLoadError::at(reason, self.path.clone())
    }

    /// The number member `key`, `None` when absent.
    ///
    /// A store number is a TOML float or integer (a finite number;
    /// TOML spells `1` and `1.0` differently, a hand-edited file may use
    /// either). An integer is accepted only while `f64` holds it exactly
    /// (|n| ≤ 2^53). Nothing else is coerced: a string, boolean or date is a
    /// type error.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not a number, or is
    /// `nan` or `±inf`.
    pub fn get_float(&self, key: &str) -> Result<Option<f64>, TomlLoadError> {
        self.value(key)?
            .map(|value| number_of(value).ok_or_else(|| self.invalid(key)))
            .transpose()
    }

    /// The array-of-tables member `key`, `None` when absent: either
    /// `[[key]]` tables or an inline array whose every element is an inline
    /// table.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is anything else. A
    /// non-table element is reported by [`TomlTables::get`], so elements are
    /// judged in document order.
    pub fn get_tables(&self, key: &str) -> Result<Option<TomlTables<'a>>, TomlLoadError> {
        let items = match self.table.get(key) {
            None => return Ok(None),
            Some(Item::ArrayOfTables(array)) => Elements::Tables(array),
            Some(Item::Value(Value::Array(array))) => Elements::Inline(array),
            Some(_) => return Err(self.invalid(key)),
        };
        Ok(Some(TomlTables {
            items,
            path: self.member_path(key),
        }))
    }

    /// The array-of-strings member `key`, `None` when absent.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the member if it is not an array. A
    /// non-string element is reported by [`TomlStrings::get`].
    pub fn get_strings(&self, key: &str) -> Result<Option<TomlStrings<'a>>, TomlLoadError> {
        match self.value(key)? {
            None => Ok(None),
            Some(Value::Array(array)) => Ok(Some(TomlStrings {
                array,
                path: self.member_path(key),
            })),
            Some(_) => Err(self.invalid(key)),
        }
    }

    /// Whether the table has a member `key`.
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.table.contains_key(key)
    }

    /// The number of members whose names are not in `known`: the unknown
    /// members a codec retains.
    #[must_use]
    pub fn unknown_count(&self, known: &[&str]) -> usize {
        self.table
            .iter()
            .filter(|(name, _)| !known.contains(name))
            .count()
    }

    /// The members whose names are not in `known`, measured as members of
    /// a compact JSON object: `(count, bytes)`, where `bytes` is the sum of
    /// each member's `"name":value` without separators. Values are measured
    /// by [`json_size`]'s rules. Lets a codec size a record's logical JSON
    /// (known members from the model, unknown ones from the file) without
    /// building it.
    #[must_use]
    pub fn unknown_json_size(&self, known: &[&str]) -> (usize, usize) {
        self.table
            .iter()
            .filter(|(name, _)| !known.contains(name))
            .fold((0, 0), |(count, bytes), (name, item)| {
                let member = json_string_size(name)
                    .saturating_add(1)
                    .saturating_add(json_size::item_size(item));
                (count + 1, bytes.saturating_add(member))
            })
    }
}

/// An array of tables in a document: `[[name]]` tables or an inline array.
#[derive(Clone, Copy)]
enum Elements<'a> {
    Tables(&'a ArrayOfTables),
    Inline(&'a Array),
}

/// A read-only view of an array-of-tables member.
pub struct TomlTables<'a> {
    items: Elements<'a>,
    path: String,
}

impl fmt::Debug for TomlTables<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TomlTables")
            .field("path", &self.path)
            .field("len", &self.len())
            .finish()
    }
}

impl<'a> TomlTables<'a> {
    /// The number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        match self.items {
            Elements::Tables(array) => array.len(),
            Elements::Inline(array) => array.len(),
        }
    }

    /// Whether the array is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The array's dotted path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Element `index`, whose path is `name[index]`; `None` past the end.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the element if it is not a table.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Result<TomlTable<'a>, TomlLoadError>> {
        let path = format!("{}[{index}]", self.path);
        match self.items {
            Elements::Tables(array) => array.get(index).map(|table| {
                Ok(TomlTable {
                    table: table as &dyn TableLike,
                    path,
                })
            }),
            Elements::Inline(array) => array.get(index).map(|value| match value {
                Value::InlineTable(table) => Ok(TomlTable {
                    table: table as &dyn TableLike,
                    path,
                }),
                _ => Err(TomlLoadError::at(LoadReason::Bounds, path)),
            }),
        }
    }
}

/// A read-only view of an array-of-strings member.
pub struct TomlStrings<'a> {
    array: &'a Array,
    path: String,
}

impl fmt::Debug for TomlStrings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TomlStrings")
            .field("path", &self.path)
            .field("len", &self.array.len())
            .finish()
    }
}

impl<'a> TomlStrings<'a> {
    /// The number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.array.len()
    }

    /// Whether the array is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.array.is_empty()
    }

    /// Element `index`; `None` past the end.
    ///
    /// # Errors
    ///
    /// A `bounds` failure naming the element (`name[index]`) if it is not a
    /// string.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Result<&'a str, TomlLoadError>> {
        self.array.get(index).map(|value| {
            value.as_str().ok_or_else(|| {
                TomlLoadError::at(LoadReason::Bounds, format!("{}[{index}]", self.path))
            })
        })
    }
}

/// A mutable table on a write path; inline tables need their own handling.
enum Container<'a> {
    Table(&'a mut Table),
    Inline(&'a mut InlineTable),
}

impl<'a> Container<'a> {
    fn child(self, name: &str) -> Result<Option<Container<'a>>, TomlWriteError> {
        match self {
            Self::Table(table) => match table.get_mut(name) {
                None => Ok(None),
                Some(Item::Table(child)) => Ok(Some(Container::Table(child))),
                Some(Item::Value(Value::InlineTable(child))) => Ok(Some(Container::Inline(child))),
                Some(_) => Err(TomlWriteError::TypeConflict),
            },
            Self::Inline(table) => match table.get_mut(name) {
                None => Ok(None),
                Some(Value::InlineTable(child)) => Ok(Some(Container::Inline(child))),
                Some(_) => Err(TomlWriteError::TypeConflict),
            },
        }
    }

    /// The child table `name`, created if missing. A created header table
    /// goes at the end of the file; one created only on the way to a deeper
    /// table is implicit, so it adds no empty `[header]`.
    fn child_or_create(
        self,
        name: &str,
        last: bool,
        placement: &mut Placement,
    ) -> Result<Container<'a>, TomlWriteError> {
        match self {
            Self::Table(table) => {
                if !table.contains_key(name) {
                    let mut fresh = Table::new();
                    fresh.set_dotted(table.is_dotted());
                    if !table.is_dotted() {
                        fresh.set_position(Some(placement.next_position));
                        placement.next_position = placement.next_position.saturating_add(1);
                        fresh.set_implicit(!last);
                        placement.created_header = last;
                    }
                    table.insert(name, Item::Table(fresh));
                } else if last
                    && let Some(Item::Table(child)) = table.get_mut(name)
                    && child.is_implicit()
                    && !child.is_dotted()
                    && child.get_values().is_empty()
                {
                    // An implicit table that gets its first value now shows
                    // a header for the first time: like a new table it goes
                    // last, so comments carried above an earlier new table
                    // stay where they were.
                    child.set_position(Some(placement.next_position));
                    placement.next_position = placement.next_position.saturating_add(1);
                    child.set_implicit(false);
                    placement.created_header = true;
                }
                match table.get_mut(name) {
                    Some(Item::Table(child)) => Ok(Container::Table(child)),
                    Some(Item::Value(Value::InlineTable(child))) => Ok(Container::Inline(child)),
                    _ => Err(TomlWriteError::TypeConflict),
                }
            }
            Self::Inline(table) => {
                let value = table
                    .entry(name)
                    .or_insert(Value::InlineTable(InlineTable::new()));
                match value {
                    Value::InlineTable(child) => Ok(Container::Inline(child)),
                    _ => Err(TomlWriteError::TypeConflict),
                }
            }
        }
    }

    fn set(self, key: &str, scalar: TomlScalar<'_>) -> Result<bool, TomlWriteError> {
        let existing = match self {
            Self::Table(ref table) => table.get(key).map(Item::as_value),
            Self::Inline(ref table) => table.get(key).map(Some),
        };
        match existing {
            Some(None) => return Err(TomlWriteError::TypeConflict),
            Some(Some(value)) if scalar.matches(value) => return Ok(false),
            _ => {}
        }
        let fresh = scalar.to_value()?;
        match self {
            Self::Table(table) => match table.get_mut(key) {
                Some(Item::Value(value)) => replace_keeping_decor(value, fresh),
                Some(_) => return Err(TomlWriteError::TypeConflict),
                None => {
                    table.insert(key, Item::Value(fresh));
                }
            },
            Self::Inline(table) => match table.get_mut(key) {
                Some(value) => replace_keeping_decor(value, fresh),
                None => append_inline(table, key, fresh),
            },
        }
        Ok(true)
    }

    fn remove(self, key: &str) -> Result<bool, TomlWriteError> {
        match self {
            Self::Table(table) => match table.get(key) {
                None => Ok(false),
                Some(Item::Value(_)) => Ok(table.remove(key).is_some()),
                Some(_) => Err(TomlWriteError::TypeConflict),
            },
            Self::Inline(table) => match table.get(key) {
                None => Ok(false),
                Some(Value::InlineTable(_)) => Err(TomlWriteError::TypeConflict),
                Some(_) => Ok(table.remove(key).is_some()),
            },
        }
    }
}

/// New header tables created by one `set`.
struct Placement {
    /// The position the next created header table takes: after every
    /// existing table, so it renders at the end of the file.
    next_position: isize,
    /// Whether the member's own table was created as a header table.
    created_header: bool,
}

/// One step of a path to a table: a key, or an element of an array of
/// tables.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Segment {
    Key(String),
    Index(usize),
}

/// What `remove` must keep, found before the member is removed.
struct Removal {
    /// The header table whose body holds the member (the nearest table on
    /// the path that is not dotted).
    header: Vec<Segment>,
    /// The member's index in that table's rendered body.
    index: usize,
    /// The comment text to keep, if the member carries any.
    comments: Option<String>,
}

fn locate_removal(
    root: &Table,
    tables: &[&str],
    key: &str,
) -> Result<Option<Removal>, TomlWriteError> {
    let mut current: &dyn TableLike = root;
    let mut header_len = 0;
    let mut inline = false;
    for (depth, name) in tables.iter().enumerate() {
        current = match current.get(name) {
            None => return Ok(None),
            Some(Item::Table(table)) => {
                if !table.is_dotted() {
                    header_len = depth + 1;
                }
                table
            }
            Some(Item::Value(Value::InlineTable(table))) => {
                inline = true;
                table
            }
            Some(_) => return Err(TomlWriteError::TypeConflict),
        };
    }
    let value = match current.get(key) {
        None => return Ok(None),
        Some(Item::Value(value)) if !value.is_inline_table() => value,
        Some(_) => return Err(TomlWriteError::TypeConflict),
    };
    let (head, rest) = tables.split_at(header_len.min(tables.len()));
    let header: Vec<Segment> = head
        .iter()
        .map(|name| Segment::Key((*name).to_owned()))
        .collect();
    // TOML 1.0 inline tables hold no comments, so nothing moves.
    let comments = if inline {
        None
    } else {
        member_comments(current.key(key), value)
    };
    let relative: Vec<&str> = rest.iter().copied().chain([key]).collect();
    let index = table_at(root, &header)
        .and_then(|table| {
            table.get_values().iter().position(|(keys, _)| {
                keys.len() == relative.len()
                    && keys
                        .iter()
                        .zip(&relative)
                        .all(|(key, name)| key.get() == *name)
            })
        })
        .unwrap_or(usize::MAX);
    Ok(Some(Removal {
        header,
        index,
        comments,
    }))
}

/// The comment lines above a member (its key's prefix) and a comment after
/// its value, as text that can stand on its own lines.
fn member_comments(key: Option<&Key>, value: &Value) -> Option<String> {
    let mut kept = String::new();
    if let Some(prefix) = key
        .and_then(|key| key.leaf_decor().prefix())
        .and_then(RawString::as_str)
        && prefix.contains('#')
    {
        kept.push_str(prefix);
    }
    if let Some(suffix) = value.decor().suffix().and_then(RawString::as_str)
        && suffix.contains('#')
    {
        kept.push_str(suffix.trim_start());
        kept.push('\n');
    }
    (!kept.is_empty()).then_some(kept)
}

fn table_at<'t>(root: &'t Table, path: &[Segment]) -> Option<&'t Table> {
    let mut current = root;
    let mut segments = path.iter();
    while let Some(segment) = segments.next() {
        let Segment::Key(name) = segment else {
            return None;
        };
        current = match current.get(name)? {
            Item::Table(table) => table,
            Item::ArrayOfTables(array) => match segments.next()? {
                Segment::Index(index) => array.get(*index)?,
                Segment::Key(_) => return None,
            },
            _ => return None,
        };
    }
    Some(current)
}

fn table_at_mut<'t>(root: &'t mut Table, path: &[Segment]) -> Option<&'t mut Table> {
    let mut current = root;
    let mut segments = path.iter();
    while let Some(segment) = segments.next() {
        let Segment::Key(name) = segment else {
            return None;
        };
        current = match current.get_mut(name)? {
            Item::Table(table) => table,
            Item::ArrayOfTables(array) => match segments.next()? {
                Segment::Index(index) => array.get_mut(*index)?,
                Segment::Key(_) => return None,
            },
            _ => return None,
        };
    }
    Some(current)
}

/// Prepends `text` to the line prefix of the body member at `names`
/// (dotted keys included) in `table`.
fn prefix_body_key(table: &mut Table, names: &[String], text: &str) {
    let Some((last, parents)) = names.split_last() else {
        return;
    };
    let mut current: &mut dyn TableLike = table;
    for name in parents {
        current = match current.get_mut(name).and_then(Item::as_table_like_mut) {
            Some(next) => next,
            None => return,
        };
    }
    if let Some(mut key) = current.key_mut(last) {
        prepend(key.leaf_decor_mut(), text, "");
    }
}

fn prepend(decor: &mut Decor, text: &str, default: &str) {
    let existing = decor
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or(default)
        .to_owned();
    decor.set_prefix(format!("{text}{existing}"));
}

/// A table in the order `toml_edit` renders header tables.
struct RenderEntry {
    path: Vec<Segment>,
    /// Whether a header (or, for the root, a body) is printed for it.
    rendered: bool,
    /// The position it sorts by: its own, or the last one seen before it.
    position: isize,
    /// Its own position; `None` for a table created by an edit (or an
    /// implicit one).
    own_position: Option<isize>,
}

/// Header tables in render order: depth-first, each taking its own position
/// or the last one seen, stably sorted with the root first (as
/// `toml_edit`'s `Display` for `DocumentMut` does).
fn render_order(root: &Table) -> Vec<RenderEntry> {
    render_entries(root)
}

/// [`render_order`], with each table's sort position.
fn render_entries(root: &Table) -> Vec<RenderEntry> {
    let mut found: Vec<RenderEntry> = Vec::new();
    let mut last_position = 0;
    let mut stack: Vec<(&Table, Vec<Segment>)> = vec![(root, Vec::new())];
    while let Some((table, path)) = stack.pop() {
        // Children are collected first and pushed in reverse, so they pop in
        // document order; `path` then moves into this table's entry.
        let mut children: Vec<(&Table, Vec<Segment>)> = Vec::new();
        for (name, item) in table {
            match item {
                Item::Table(child) => {
                    // clone: each child owns its path; siblings share the parent's.
                    let mut child_path = path.clone();
                    child_path.push(Segment::Key(name.to_owned()));
                    children.push((child, child_path));
                }
                Item::ArrayOfTables(array) => {
                    for (index, child) in array.iter().enumerate() {
                        // clone: each element owns its path; siblings share the parent's.
                        let mut child_path = path.clone();
                        child_path.push(Segment::Key(name.to_owned()));
                        child_path.push(Segment::Index(index));
                        children.push((child, child_path));
                    }
                }
                Item::None | Item::Value(_) => {}
            }
        }
        if !table.is_dotted() {
            if let Some(position) = table.position() {
                last_position = position;
            }
            let rendered = !(table.is_implicit() && table.get_values().is_empty());
            found.push(RenderEntry {
                path,
                rendered,
                position: last_position,
                own_position: table.position(),
            });
        }
        stack.extend(children.into_iter().rev());
    }
    found.sort_by_key(|entry| (!entry.path.is_empty(), entry.position));
    found
}

/// The highest table position in the document, so a new table can go last.
fn max_position(root: &Table) -> isize {
    let mut highest = 0;
    let mut stack = vec![root];
    while let Some(table) = stack.pop() {
        highest = highest.max(table.position().unwrap_or(0));
        for (_, item) in table {
            match item {
                Item::Table(child) => stack.push(child),
                Item::ArrayOfTables(array) => stack.extend(array.iter()),
                Item::None | Item::Value(_) => {}
            }
        }
    }
    highest
}

/// Checks, before anything is created, that every existing table on the
/// path is a table and the member is not one, so a failed `set` leaves the
/// document exactly as it was.
fn path_is_writable(root: &Table, tables: &[&str], key: &str) -> bool {
    let mut current: &dyn TableLike = root;
    for name in tables {
        current = match current.get(name) {
            None => return true,
            Some(Item::Table(table)) => table,
            Some(Item::Value(Value::InlineTable(table))) => table,
            Some(_) => return false,
        };
    }
    matches!(
        current.get(key),
        None | Some(Item::Value(
            Value::String(_) | Value::Integer(_) | Value::Float(_) | Value::Boolean(_)
        ))
    )
}

fn replace_keeping_decor(value: &mut Value, fresh: Value) {
    let decor = std::mem::take(value.decor_mut());
    *value = fresh;
    *value.decor_mut() = decor;
}

/// Appends to an inline table, moving the old last value's closing space to
/// the new value so the result reads `{ a = 1, b = 2 }`, not `{ a = 1 , b = 2 }`.
fn append_inline(table: &mut InlineTable, key: &str, mut value: Value) {
    let closing = table.iter_mut().last().and_then(|(_, last)| {
        let suffix = last.decor().suffix().and_then(RawString::as_str)?;
        let suffix = suffix.to_owned();
        last.decor_mut().set_suffix("");
        Some(suffix)
    });
    if let Some(closing) = closing {
        *value.decor_mut() = Decor::new(" ", closing);
    }
    table.insert(key, value);
}

/// Compares the formatter's output with the source without buffering a render.
fn reproduces(doc: &DocumentMut, text: &str) -> bool {
    let mut comparison = SourceComparison {
        remaining: Some(text.as_bytes()),
        pending_cr: false,
    };
    fmt::write(&mut comparison, format_args!("{doc}")).is_ok() && comparison.finish()
}

struct SourceComparison<'a> {
    /// `None` means the render has already supplied a missing final LF.
    remaining: Option<&'a [u8]>,
    pending_cr: bool,
}

impl SourceComparison<'_> {
    fn compare(&mut self, rendered: &[u8]) -> fmt::Result {
        if rendered.is_empty() {
            return Ok(());
        }
        let source = self.remaining.ok_or(fmt::Error)?;
        // A prefix ending in CR can split a source CRLF. All other identical
        // prefixes can be consumed without looking at individual bytes.
        if rendered.last() != Some(&b'\r')
            && let Some(rest) = source.strip_prefix(rendered)
        {
            self.remaining = Some(rest);
            return Ok(());
        }

        for (index, &byte) in rendered.iter().enumerate() {
            if byte == b'\r' && rendered.get(index + 1) == Some(&b'\n') {
                continue;
            }
            let source = self.remaining.ok_or(fmt::Error)?;
            self.remaining = match source {
                [b'\r', b'\n', rest @ ..] if byte == b'\n' => Some(rest),
                [b'\r', b'\n', ..] => return Err(fmt::Error),
                [first, rest @ ..] if *first == byte => Some(rest),
                [] if byte == b'\n' => None,
                _ => return Err(fmt::Error),
            };
        }
        Ok(())
    }

    fn finish(mut self) -> bool {
        (!self.pending_cr || self.compare(b"\r").is_ok())
            && self.remaining.is_none_or(<[u8]>::is_empty)
    }
}

impl fmt::Write for SourceComparison<'_> {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        if part.is_empty() {
            return Ok(());
        }
        // The formatter may split CRLF between chunks.
        if std::mem::take(&mut self.pending_cr) && !part.starts_with('\n') {
            self.compare(b"\r")?;
        }
        let bytes = part.as_bytes();
        if let Some(prefix) = bytes.strip_suffix(b"\r") {
            self.pending_cr = true;
            self.compare(prefix)
        } else {
            self.compare(bytes)
        }
    }
}

#[test]
fn source_comparison_checks_chunk_boundaries_and_end_of_input() {
    use std::fmt::Write as _;

    let cases: &[(&str, &[&str], bool)] = &[
        ("a\nb", &["a\r", "\nb"], true),
        ("a\rb", &["a\r", "b"], true),
        ("a\r", &["a", "\r"], true),
        ("a", &["a\r"], false),
        ("a", &["a", "\n"], true),
        ("a", &["a\r", "\n"], true),
        ("a", &["a\r", "\n", "\n"], false),
        ("ab", &["a"], false),
        ("ab", &["a", "c"], false),
    ];
    for &(source, chunks, expected) in cases {
        let mut comparison = SourceComparison {
            remaining: Some(source.as_bytes()),
            pending_cr: false,
        };
        let written = chunks
            .iter()
            .try_for_each(|chunk| comparison.write_str(chunk));
        assert_eq!(
            written.is_ok() && comparison.finish(),
            expected,
            "source {source:?}, render chunks {chunks:?}"
        );
    }
}

fn check_schema_version(root: &Table) -> Result<(), TomlLoadError> {
    match root.get(SCHEMA_VERSION).and_then(Item::as_integer) {
        Some(SUPPORTED_VERSION) => Ok(()),
        _ => Err(TomlLoadError::new(LoadReason::Version)),
    }
}

/// A structural rule a document breaks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Violation {
    /// TOML 1.1 syntax, which store documents do not admit.
    Syntax,
    /// Nesting deeper than [`MAX_NESTING`].
    Depth,
}

#[derive(Clone, Copy)]
enum Node<'a> {
    Table(&'a Table),
    Item(&'a Item),
    Value(&'a Value),
}

/// Walks the whole tree, unknown members included, with an explicit stack
/// (no recursion on document-controlled depth). Checks the nesting limit and
/// rejects the TOML 1.1 extensions the parser accepts: newlines, comments or
/// a trailing comma inside an inline table, `\e` and `\x` escapes, and times
/// without seconds.
fn check_tree(root: &Table) -> Result<(), Violation> {
    let mut stack: Vec<(Node<'_>, usize)> = vec![(Node::Table(root), 1)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_NESTING {
            return Err(Violation::Depth);
        }
        let child = depth + 1;
        match node {
            Node::Table(table) => {
                for (name, item) in table {
                    if let Some(key) = table.key(name) {
                        check_key_repr(key)?;
                    }
                    stack.push((Node::Item(item), child));
                }
            }
            Node::Item(item) => match item {
                Item::None => {}
                Item::Value(value) => stack.push((Node::Value(value), depth)),
                Item::Table(table) => stack.push((Node::Table(table), depth)),
                Item::ArrayOfTables(array) => {
                    for table in array {
                        stack.push((Node::Table(table), child));
                    }
                }
            },
            Node::Value(value) => match value {
                Value::String(string) => {
                    if let Some(repr) = string.as_repr() {
                        check_basic_escapes(repr.as_raw())?;
                    }
                }
                Value::Datetime(datetime) => {
                    if datetime
                        .value()
                        .time
                        .is_some_and(|time| time.second.is_none())
                    {
                        return Err(Violation::Syntax);
                    }
                }
                Value::Integer(_) | Value::Float(_) | Value::Boolean(_) => {}
                Value::Array(array) => {
                    for element in array {
                        stack.push((Node::Value(element), child));
                    }
                }
                Value::InlineTable(table) => {
                    check_inline_layout(table)?;
                    for (name, member) in table {
                        if let Some(key) = table.key(name) {
                            check_key_repr(key)?;
                        }
                        stack.push((Node::Value(member), child));
                    }
                }
            },
        }
    }
    Ok(())
}

fn check_key_repr(key: &Key) -> Result<(), Violation> {
    match key.as_repr() {
        Some(repr) => check_basic_escapes(repr.as_raw()),
        None => Ok(()),
    }
}

/// Rejects the TOML 1.1 escapes `\e` and `\xHH` in a basic string's raw text.
/// Literal strings have no escapes; an unreadable raw span fails closed.
fn check_basic_escapes(raw: &RawString) -> Result<(), Violation> {
    let text = raw.as_str().ok_or(Violation::Syntax)?;
    if !text.starts_with('"') {
        return Ok(());
    }
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.next(), Some('e' | 'x')) {
            return Err(Violation::Syntax);
        }
    }
    Ok(())
}

/// TOML 1.0 keeps an inline table on one line: only spaces and tabs between
/// its tokens, and no trailing comma.
fn check_inline_layout(table: &InlineTable) -> Result<(), Violation> {
    if table.trailing_comma() || !is_inline_space(Some(table.trailing())) {
        return Err(Violation::Syntax);
    }
    for (name, value) in table {
        let decors = table
            .key(name)
            .into_iter()
            .flat_map(|key| [key.leaf_decor(), key.dotted_decor()])
            .chain([value.decor()]);
        for decor in decors {
            if !is_inline_space(decor.prefix()) || !is_inline_space(decor.suffix()) {
                return Err(Violation::Syntax);
            }
        }
    }
    Ok(())
}

fn is_inline_space(raw: Option<&RawString>) -> bool {
    raw.is_none_or(|raw| {
        raw.as_str()
            .is_some_and(|text| text.chars().all(|c| c == ' ' || c == '\t'))
    })
}
