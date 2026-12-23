//! Nested, in-place edits of a store document: known members inside tables
//! and arrays of tables at any depth.
//!
//! [`super::TomlDocument::edit`] hands a closure the root as a
//! [`TomlTableMut`]. Through it a codec sets scalars, replaces string
//! arrays, removes members, descends into tables and reconciles arrays of
//! tables element by element, so each kept record keeps its comments,
//! layout and unknown members. After the closure a document-wide pass:
//! 1. puts comments of removed header tables above the next table the file
//!    renders after them, or at the end of the file;
//! 2. keeps comments that ended the file above tables appended at its end
//!    (as `set` does);
//! 3. checks that the rendering parses back to the same structure (every
//!    `[[array]]` element in order, every sub-table under its own element)
//!    and, if an edit reordered elements, renumbers the tables in document
//!    order so it does.
//!
//! Comments move, they are not dropped: a removed member's comment lines
//! and the comment on its line go to the next member of its table, else to
//! the next table header, else to the end of the file. A removed
//! header table, or a removed `[[array]]` element, keeps the comments above
//! its header and on its header line the same way; the comments inside its
//! body go with it.

use std::collections::HashMap;
use std::fmt;

use toml_edit::{
    Array, ArrayOfTables, Decor, DocumentMut, InlineTable, Item, RawString, Table, Value,
};

use super::{Segment, TomlScalar, TomlWriteError, append_inline, render_entries, table_at_mut};

/// What the edit leaves for the document-wide pass.
#[derive(Debug, Default)]
pub(super) struct EditLog {
    /// Comments of removed members that had no next member in their table:
    /// each goes above the first table rendered after `anchor`.
    orphans: Vec<Orphan>,
}

#[derive(Debug)]
struct Orphan {
    anchor: isize,
    text: String,
}

enum Target<'a> {
    Std(&'a mut Table),
    Inline(&'a mut InlineTable),
}

/// A mutable view of one table (header, dotted or inline) inside a document
/// being edited. Obtained from [`super::TomlDocument::edit`].
pub struct TomlTableMut<'a> {
    target: Target<'a>,
    log: &'a mut EditLog,
    /// The document position of the nearest header table at or above this
    /// one: where a comment with nowhere else to go is anchored.
    anchor: isize,
}

impl fmt::Debug for TomlTableMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, len) = match &self.target {
            Target::Std(table) => ("table", table.len()),
            Target::Inline(table) => ("inline", table.len()),
        };
        f.debug_struct("TomlTableMut")
            .field("kind", &kind)
            .field("len", &len)
            .finish_non_exhaustive()
    }
}

impl<'a> TomlTableMut<'a> {
    pub(super) fn root(table: &'a mut Table, log: &'a mut EditLog) -> Self {
        let anchor = table.position().unwrap_or(0);
        Self {
            target: Target::Std(table),
            log,
            anchor,
        }
    }

    /// Whether the table has a member `key`.
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        match &self.target {
            Target::Std(table) => table.contains_key(key),
            Target::Inline(table) => table.contains_key(key),
        }
    }

    /// Sets the scalar member `key`. An existing value keeps its comments and
    /// spacing; a missing one is appended. Returns whether anything changed
    /// (a float equal to an existing integer is no change).
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if the member exists and is not a
    /// scalar, or the value is a non-finite float. Nothing changes then.
    pub fn set(&mut self, key: &str, value: TomlScalar<'_>) -> Result<bool, TomlWriteError> {
        let fresh = value.to_value()?;
        let existing = match &mut self.target {
            Target::Std(table) => match table.get_mut(key) {
                None => None,
                Some(Item::Value(existing)) => Some(existing),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
            Target::Inline(table) => table.get_mut(key),
        };
        match existing {
            Some(existing) => {
                if !is_scalar(existing) {
                    return Err(TomlWriteError::TypeConflict);
                }
                if value.matches(existing) {
                    return Ok(false);
                }
                let decor = std::mem::take(existing.decor_mut());
                *existing = fresh;
                *existing.decor_mut() = decor;
            }
            None => self.insert_value(key, fresh),
        }
        Ok(true)
    }

    /// Sets the member `key` to an array of strings. Elements that stay keep
    /// the comments and line breaks around them; comments of removed
    /// elements stay inside the array. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if the member exists and is not an
    /// array of strings. Nothing changes then.
    pub fn set_strings<S: AsRef<str>>(
        &mut self,
        key: &str,
        values: &[S],
    ) -> Result<bool, TomlWriteError> {
        let existing = match &mut self.target {
            Target::Std(table) => match table.get_mut(key) {
                None => None,
                Some(Item::Value(existing)) => Some(existing),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
            Target::Inline(table) => table.get_mut(key),
        };
        let Some(existing) = existing else {
            let array: Array = values.iter().map(AsRef::as_ref).collect();
            self.insert_value(key, Value::Array(array));
            return Ok(true);
        };
        let Value::Array(array) = existing else {
            return Err(TomlWriteError::TypeConflict);
        };
        if array.iter().any(|value| value.as_str().is_none()) {
            return Err(TomlWriteError::TypeConflict);
        }
        if array.len() == values.len()
            && array
                .iter()
                .zip(values)
                .all(|(old, new)| old.as_str() == Some(new.as_ref()))
        {
            return Ok(false);
        }
        replace_strings(array, values);
        Ok(true)
    }

    /// Removes the member `key` (a value, or a header, dotted or inline
    /// table, or an array of tables), keeping its comments as the module
    /// documentation says. Returns whether it was present.
    ///
    /// # Errors
    ///
    /// Never for a present member; the `Result` keeps the writer API
    /// uniform.
    pub fn remove(&mut self, key: &str) -> Result<bool, TomlWriteError> {
        match &mut self.target {
            Target::Inline(table) => Ok(remove_inline(table, key)),
            Target::Std(table) => {
                let Some(index) = table.iter().position(|(name, _)| name == key) else {
                    return Ok(false);
                };
                let Some((removed_key, item)) = table.remove_entry(key) else {
                    return Ok(false);
                };
                match item {
                    Item::Value(value) => {
                        let mut text = String::new();
                        push_comment(&mut text, removed_key.leaf_decor().prefix());
                        push_value_comments(&mut text, &value);
                        self.place_body_comments(index, text);
                    }
                    Item::Table(removed) if removed.is_dotted() => {
                        let mut text = String::new();
                        push_dotted_comments(&mut text, &removed);
                        self.place_body_comments(index, text);
                    }
                    Item::Table(removed) => self.log_header(&removed),
                    Item::ArrayOfTables(removed) => {
                        for element in &removed {
                            self.log_header(element);
                        }
                    }
                    Item::None => {}
                }
                Ok(true)
            }
        }
    }

    /// The table member `key` (header, dotted or inline), `None` if absent.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if the member is not a table.
    pub fn table(&mut self, key: &str) -> Result<Option<TomlTableMut<'_>>, TomlWriteError> {
        let anchor = self.anchor;
        let target = match &mut self.target {
            Target::Std(table) => match table.get_mut(key) {
                None => return Ok(None),
                Some(Item::Table(child)) => Target::Std(child),
                Some(Item::Value(Value::InlineTable(child))) => Target::Inline(child),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
            Target::Inline(table) => match table.get_mut(key) {
                None => return Ok(None),
                Some(Value::InlineTable(child)) => Target::Inline(child),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
        };
        let anchor = match &target {
            Target::Std(child) if !child.is_dotted() => child.position().unwrap_or(anchor),
            _ => anchor,
        };
        Ok(Some(TomlTableMut {
            target,
            log: &mut *self.log,
            anchor,
        }))
    }

    /// The table member `key`, created empty if absent: a header table in a
    /// header table, a dotted table in a dotted one, an inline table in an
    /// inline one.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if the member exists and is not a
    /// table.
    pub fn table_or_insert(&mut self, key: &str) -> Result<TomlTableMut<'_>, TomlWriteError> {
        if !self.contains(key) {
            match &mut self.target {
                Target::Std(table) => {
                    let mut fresh = Table::new();
                    fresh.set_dotted(table.is_dotted());
                    table.insert(key, Item::Table(fresh));
                    show(table);
                }
                Target::Inline(table) => {
                    append_inline(table, key, Value::InlineTable(InlineTable::new()));
                }
            }
        }
        self.table(key)?.ok_or(TomlWriteError::TypeConflict)
    }

    /// Reconciles the array-of-tables member `key` to `plan`: element `i` of
    /// the result is old element `j` (moved with its comments and unknown
    /// members) where `plan[i] == Some(j)`, or a new empty table where
    /// `plan[i] == None`. Old elements the plan does not name are removed,
    /// their header comments kept.
    ///
    /// An absent member is created only if the plan is not empty: `[[key]]`
    /// tables under a header table, an inline array of inline tables under a
    /// dotted or inline table. An existing inline array stays inline, except
    /// that an empty one (`key = []`) under a header table becomes `[[key]]`
    /// tables when the plan adds elements.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::InvalidPlan`] if the plan names a missing element
    /// or one element twice; [`TomlWriteError::TypeConflict`] if the member
    /// is not an array of tables. Nothing changes then.
    pub fn tables(
        &mut self,
        key: &str,
        plan: &[Option<usize>],
    ) -> Result<TomlTablesMut<'_>, TomlWriteError> {
        let old_len = self.tables_len(key)?;
        check_plan(plan, old_len)?;
        let anchor = self.anchor;
        if old_len == 0 && !plan.is_empty() {
            self.prepare_new_array(key)?;
        }
        let elements = match &mut self.target {
            Target::Std(table) => match table.get_mut(key) {
                None => Elements::Empty,
                Some(Item::ArrayOfTables(array)) => Elements::Tables(array),
                Some(Item::Value(Value::Array(array))) => Elements::Inline(array),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
            Target::Inline(table) => match table.get_mut(key) {
                None => Elements::Empty,
                Some(Value::Array(array)) => Elements::Inline(array),
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
        };
        let mut view = TomlTablesMut {
            elements,
            log: &mut *self.log,
            anchor,
        };
        view.reconcile(plan);
        Ok(view)
    }

    /// Makes the member `key` an explicitly empty array (`key = []`), for a
    /// list whose absent default is not empty. Old elements are removed with
    /// their comments kept. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`TomlWriteError::TypeConflict`] if the member is not an array of
    /// tables.
    pub fn clear_tables(&mut self, key: &str) -> Result<bool, TomlWriteError> {
        let len = self.tables_len(key)?;
        let is_inline_array = match &self.target {
            Target::Std(table) => matches!(table.get(key), Some(Item::Value(Value::Array(_)))),
            Target::Inline(table) => matches!(table.get(key), Some(Value::Array(_))),
        };
        if is_inline_array {
            if len == 0 {
                return Ok(false);
            }
            self.tables(key, &[])?;
            return Ok(true);
        }
        self.remove(key)?;
        self.insert_value(key, Value::Array(Array::new()));
        Ok(true)
    }

    /// The number of elements of the array of tables `key` (0 if absent).
    fn tables_len(&self, key: &str) -> Result<usize, TomlWriteError> {
        let value = match &self.target {
            Target::Std(table) => match table.get(key) {
                None => return Ok(0),
                Some(Item::ArrayOfTables(array)) => return Ok(array.len()),
                Some(Item::Value(value)) => value,
                Some(_) => return Err(TomlWriteError::TypeConflict),
            },
            Target::Inline(table) => match table.get(key) {
                None => return Ok(0),
                Some(value) => value,
            },
        };
        match value {
            Value::Array(array) if array.iter().all(Value::is_inline_table) => Ok(array.len()),
            _ => Err(TomlWriteError::TypeConflict),
        }
    }

    /// Creates the container for a new array of tables, or turns an empty
    /// inline array under a header table into `[[key]]` tables.
    fn prepare_new_array(&mut self, key: &str) -> Result<(), TomlWriteError> {
        let header_parent = matches!(&self.target, Target::Std(table) if !table.is_dotted());
        let present = self.contains(key);
        if present && !header_parent {
            return Ok(());
        }
        if present {
            self.remove(key)?;
        }
        let fresh = if header_parent {
            Item::ArrayOfTables(ArrayOfTables::new())
        } else {
            Item::Value(Value::Array(Array::new()))
        };
        match &mut self.target {
            Target::Std(table) => {
                table.insert(key, fresh);
                show(table);
            }
            Target::Inline(table) => {
                if let Item::Value(value) = fresh {
                    append_inline(table, key, value);
                }
            }
        }
        Ok(())
    }

    fn insert_value(&mut self, key: &str, value: Value) {
        match &mut self.target {
            Target::Std(table) => {
                table.insert(key, Item::Value(value));
                show(table);
            }
            Target::Inline(table) => append_inline(table, key, value),
        }
    }

    /// Puts `text` (comments of the member that was at `index`) on the next
    /// body member of this table, else logs it for the next table header.
    fn place_body_comments(&mut self, index: usize, text: String) {
        if text.is_empty() {
            return;
        }
        if let Target::Std(table) = &mut self.target
            && prefix_next_body_line(table, index, &text)
        {
            return;
        }
        self.log.orphans.push(Orphan {
            anchor: self.anchor,
            text,
        });
    }

    /// Logs the comments above a removed header table and on its header
    /// line, anchored after the last table of its subtree.
    fn log_header(&mut self, removed: &Table) {
        let mut text = String::new();
        push_comment(&mut text, removed.decor().prefix());
        push_suffix_comment(&mut text, removed.decor().suffix());
        if !text.is_empty() {
            self.log.orphans.push(Orphan {
                anchor: last_position(removed).unwrap_or(self.anchor),
                text,
            });
        }
    }
}

/// A mutable view of an array of tables, after [`TomlTableMut::tables`].
pub struct TomlTablesMut<'a> {
    elements: Elements<'a>,
    log: &'a mut EditLog,
    anchor: isize,
}

impl fmt::Debug for TomlTablesMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TomlTablesMut")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

enum Elements<'a> {
    Empty,
    Tables(&'a mut ArrayOfTables),
    Inline(&'a mut Array),
}

impl TomlTablesMut<'_> {
    /// The number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        match &self.elements {
            Elements::Empty => 0,
            Elements::Tables(array) => array.len(),
            Elements::Inline(array) => array.len(),
        }
    }

    /// Whether the array is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Element `index`, `None` past the end.
    pub fn get(&mut self, index: usize) -> Option<TomlTableMut<'_>> {
        let anchor = self.anchor;
        let (target, anchor) = match &mut self.elements {
            Elements::Empty => return None,
            Elements::Tables(array) => {
                let table = array.get_mut(index)?;
                let anchor = table.position().unwrap_or(anchor);
                (Target::Std(table), anchor)
            }
            Elements::Inline(array) => match array.get_mut(index)? {
                Value::InlineTable(table) => (Target::Inline(table), anchor),
                _ => return None,
            },
        };
        Some(TomlTableMut {
            target,
            log: &mut *self.log,
            anchor,
        })
    }

    /// Applies a checked plan (see [`TomlTableMut::tables`]).
    fn reconcile(&mut self, plan: &[Option<usize>]) {
        match &mut self.elements {
            Elements::Empty => {}
            Elements::Tables(array) => {
                if is_identity(plan, array.len()) {
                    return;
                }
                let mut old: Vec<Option<Table>> =
                    std::mem::take(*array).into_iter().map(Some).collect();
                for slot in plan {
                    let element = slot
                        .and_then(|index| old.get_mut(index).and_then(Option::take))
                        .unwrap_or_default();
                    array.push(element);
                }
                for removed in old.into_iter().flatten() {
                    let mut text = String::new();
                    push_comment(&mut text, removed.decor().prefix());
                    push_suffix_comment(&mut text, removed.decor().suffix());
                    if !text.is_empty() {
                        self.log.orphans.push(Orphan {
                            anchor: last_position(&removed).unwrap_or(self.anchor),
                            text,
                        });
                    }
                }
            }
            Elements::Inline(array) => {
                if is_identity(plan, array.len()) {
                    return;
                }
                reconcile_inline(array, plan);
            }
        }
    }
}

/// Whether `plan` keeps every one of `len` elements where it is.
fn is_identity(plan: &[Option<usize>], len: usize) -> bool {
    plan.len() == len
        && plan
            .iter()
            .enumerate()
            .all(|(index, slot)| *slot == Some(index))
}

fn check_plan(plan: &[Option<usize>], old_len: usize) -> Result<(), TomlWriteError> {
    let mut used = vec![false; old_len];
    for index in plan.iter().flatten() {
        match used.get_mut(*index) {
            Some(seen) if !*seen => *seen = true,
            _ => return Err(TomlWriteError::InvalidPlan),
        }
    }
    Ok(())
}

/// Rebuilds an inline array of inline tables to `plan`. A removed element's
/// comments go before the element now at its index, else before `]`.
fn reconcile_inline(array: &mut Array, plan: &[Option<usize>]) {
    let mut taken = std::mem::take(array);
    let decor = std::mem::take(taken.decor_mut());
    // clone: the raw trailing text outlives the array it is taken from.
    let trailing = taken.trailing().clone();
    let trailing_comma = taken.trailing_comma();
    let mut old: Vec<Option<Value>> = taken.into_iter().map(Some).collect();
    let mut fresh: Vec<Value> = plan
        .iter()
        .map(|slot| {
            slot.and_then(|index| old.get_mut(index).and_then(Option::take))
                .unwrap_or_else(|| Value::InlineTable(InlineTable::new()))
        })
        .collect();
    let mut carried = String::new();
    for (index, removed) in old.into_iter().enumerate() {
        let Some(removed) = removed else { continue };
        let mut text = String::new();
        push_comment(&mut text, removed.decor().prefix());
        if text.is_empty() {
            continue;
        }
        match fresh.get_mut(index) {
            Some(value) => prepend(value.decor_mut(), &text, ""),
            None => carried.push_str(&text),
        }
    }
    for value in fresh {
        array.push_formatted(value);
    }
    *array.decor_mut() = decor;
    let trailing = trailing.as_str().unwrap_or_default();
    array.set_trailing(format!("{carried}{trailing}"));
    array.set_trailing_comma(trailing_comma && !array.is_empty());
}

/// Replaces the elements of a string array. A kept element keeps its decor
/// only when that decor holds a line break or a comment, so a reorder does
/// not misplace the default spacing.
fn replace_strings<S: AsRef<str>>(array: &mut Array, values: &[S]) {
    let mut taken = std::mem::take(array);
    let decor = std::mem::take(taken.decor_mut());
    // clone: the raw trailing text outlives the array it is taken from.
    let trailing = taken.trailing().clone();
    let trailing_comma = taken.trailing_comma();
    let mut old: Vec<Option<Value>> = taken.into_iter().map(Some).collect();
    for wanted in values {
        let wanted = wanted.as_ref();
        let kept = old
            .iter_mut()
            .find(|slot| slot.as_ref().and_then(Value::as_str) == Some(wanted))
            .and_then(Option::take);
        let value = match kept {
            Some(mut value) => {
                if !is_layout(value.decor()) {
                    *value.decor_mut() = Decor::default();
                }
                value
            }
            None => Value::from(wanted),
        };
        array.push_formatted(value);
    }
    let mut carried = String::new();
    for removed in old.into_iter().flatten() {
        push_comment(&mut carried, removed.decor().prefix());
    }
    *array.decor_mut() = decor;
    let trailing = trailing.as_str().unwrap_or_default();
    array.set_trailing(format!("{carried}{trailing}"));
    array.set_trailing_comma(trailing_comma && !array.is_empty());
}

fn is_layout(decor: &Decor) -> bool {
    [decor.prefix(), decor.suffix()]
        .into_iter()
        .flatten()
        .filter_map(RawString::as_str)
        .any(|text| text.contains('\n') || text.contains('#'))
}

fn is_scalar(value: &Value) -> bool {
    matches!(
        value,
        Value::String(_) | Value::Integer(_) | Value::Float(_) | Value::Boolean(_)
    )
}

/// A table that gets a member must render: an implicit table (one that
/// existed only as the parent of deeper tables) becomes explicit.
fn show(table: &mut Table) {
    if table.is_implicit() {
        table.set_implicit(false);
    }
}

/// Removes `key` from an inline table, moving the spacing around it so the
/// table still reads `{ a = 1, b = 2 }`. TOML 1.0 inline tables hold no
/// comments, so there is nothing to keep.
fn remove_inline(table: &mut InlineTable, key: &str) -> bool {
    let Some(index) = table.iter().position(|(name, _)| name == key) else {
        return false;
    };
    let Some((removed_key, removed)) = table.remove_entry(key) else {
        return false;
    };
    let len = table.len();
    if len == 0 {
        return true;
    }
    if index == len
        && let Some((_, last)) = table.iter_mut().last()
    {
        let closing = removed
            .decor()
            .suffix()
            .and_then(RawString::as_str)
            .unwrap_or(" ")
            .to_owned();
        last.decor_mut().set_suffix(closing);
    }
    if index == 0
        && let Some((mut first, _)) = table.iter_mut().next()
    {
        let opening = removed_key
            .leaf_decor()
            .prefix()
            .and_then(RawString::as_str)
            .unwrap_or(" ")
            .to_owned();
        first.leaf_decor_mut().set_prefix(opening);
    }
    true
}

/// Prepends `text` to the next body line at or after `index` (a value, or
/// the first value of a dotted table); `false` if there is none.
fn prefix_next_body_line(table: &mut Table, index: usize, text: &str) -> bool {
    let mut current = table;
    let mut start = index;
    loop {
        let Some((name, is_value)) =
            current
                .iter()
                .skip(start)
                .find_map(|(name, item)| match item {
                    Item::Value(_) => Some((name.to_owned(), true)),
                    Item::Table(child) if child.is_dotted() && !child.get_values().is_empty() => {
                        Some((name.to_owned(), false))
                    }
                    Item::None | Item::Table(_) | Item::ArrayOfTables(_) => None,
                })
        else {
            return false;
        };
        if is_value {
            return match current.key_mut(&name) {
                Some(mut key) => {
                    prepend(key.leaf_decor_mut(), text, "");
                    true
                }
                None => false,
            };
        }
        match current.get_mut(&name) {
            Some(Item::Table(child)) => {
                current = child;
                start = 0;
            }
            _ => return false,
        }
    }
}

/// Appends the comment lines of a prefix (cut after its last line break),
/// if it holds a comment.
fn push_comment(text: &mut String, raw: Option<&RawString>) {
    let Some(raw) = raw.and_then(RawString::as_str) else {
        return;
    };
    if !raw.contains('#') {
        return;
    }
    match raw.rfind('\n') {
        Some(end) if !raw[end..].contains('#') => text.push_str(&raw[..=end]),
        _ => {
            text.push_str(raw);
            text.push('\n');
        }
    }
}

/// Appends a comment that followed a value or a header on its line, as a
/// line of its own.
fn push_suffix_comment(text: &mut String, raw: Option<&RawString>) {
    if let Some(raw) = raw.and_then(RawString::as_str)
        && raw.contains('#')
    {
        text.push_str(raw.trim_start());
        text.push('\n');
    }
}

/// The comments a removed value carries: after it on its line, and inside
/// it when it is a multi-line array.
fn push_value_comments(text: &mut String, value: &Value) {
    push_suffix_comment(text, value.decor().suffix());
    let mut stack = vec![value];
    while let Some(value) = stack.pop() {
        if let Value::Array(array) = value {
            for element in array {
                push_comment(text, element.decor().prefix());
                push_suffix_comment(text, element.decor().suffix());
            }
            push_comment(text, Some(array.trailing()));
            stack.extend(array.iter());
        }
    }
}

/// The comments on the lines of a removed dotted table, in order.
fn push_dotted_comments(text: &mut String, table: &Table) {
    for (keys, value) in table.get_values() {
        if let Some(leaf) = keys.last() {
            push_comment(text, leaf.leaf_decor().prefix());
        }
        push_value_comments(text, value);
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

/// The highest document position in a table's subtree.
fn last_position(table: &Table) -> Option<isize> {
    let mut highest = None;
    let mut stack = vec![table];
    while let Some(table) = stack.pop() {
        if let Some(position) = table.position() {
            highest = highest.max(Some(position));
        }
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

/// The document-wide pass after an edit (see the module documentation).
pub(super) fn finish(doc: &mut DocumentMut, log: EditLog) -> Result<(), TomlWriteError> {
    place_orphans(doc, log.orphans);
    keep_trailing_above_new_tables(doc);
    if !layout_is_faithful(doc.as_table()) {
        renumber(doc.as_table_mut());
        if !layout_is_faithful(doc.as_table()) {
            return Err(TomlWriteError::InvalidSyntax);
        }
    }
    Ok(())
}

fn place_orphans(doc: &mut DocumentMut, orphans: Vec<Orphan>) {
    if orphans.is_empty() {
        return;
    }
    let entries = render_entries(doc.as_table());
    let mut by_target: Vec<(Option<Vec<Segment>>, String)> = Vec::new();
    for orphan in orphans {
        let target = entries
            .iter()
            .find(|entry| {
                entry.rendered && !entry.path.is_empty() && entry.position > orphan.anchor
            })
            // clone: the path outlives the borrowed render order.
            .map(|entry| entry.path.clone());
        match by_target.iter_mut().find(|(path, _)| *path == target) {
            Some((_, text)) => text.push_str(&orphan.text),
            None => by_target.push((target, orphan.text)),
        }
    }
    for (target, text) in by_target {
        if let Some(table) = target.and_then(|path| table_at_mut(doc.as_table_mut(), &path)) {
            prepend(table.decor_mut(), &text, "\n");
        } else {
            let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
            doc.set_trailing(format!("{text}{trailing}"));
        }
    }
}

/// Comments that ended the file stay above header tables this edit
/// appended at its end.
fn keep_trailing_above_new_tables(doc: &mut DocumentMut) {
    let trailing = match doc.trailing().as_str() {
        Some(text) if text.contains('#') => text.to_owned(),
        _ => return,
    };
    let entries = render_entries(doc.as_table());
    let rendered: Vec<_> = entries
        .iter()
        .filter(|entry| entry.rendered && !entry.path.is_empty())
        .collect();
    let first_new = rendered
        .iter()
        .rposition(|entry| entry.own_position.is_some())
        .map_or(0, |last_old| last_old + 1);
    // clone: the path outlives the borrowed render order.
    let Some(target) = rendered.get(first_new).map(|entry| entry.path.clone()) else {
        return;
    };
    if let Some(table) = table_at_mut(doc.as_table_mut(), &target) {
        prepend(table.decor_mut(), &trailing, "\n");
        doc.set_trailing("");
    }
}

/// Whether the rendering parses back to this structure: every `[[array]]`
/// element renders in order, and every table inside an element renders
/// after that element's header and before the next one.
fn layout_is_faithful(root: &Table) -> bool {
    let mut current: HashMap<Vec<Segment>, usize> = HashMap::new();
    for entry in render_entries(root) {
        if !entry.rendered {
            continue;
        }
        for (depth, segment) in entry.path.iter().enumerate() {
            let Segment::Index(index) = segment else {
                continue;
            };
            let Some(array) = entry.path.get(..depth) else {
                return false;
            };
            if depth + 1 == entry.path.len() {
                let expected = current.get(array).map_or(0, |last| last + 1);
                if *index != expected {
                    return false;
                }
                current.insert(array.to_vec(), *index);
            } else if current.get(array) != Some(index) {
                return false;
            }
        }
    }
    true
}

/// Gives every header table a position in depth-first document order, so
/// the rendering follows the structure exactly.
fn renumber(root: &mut Table) {
    let mut paths: Vec<Vec<Segment>> = Vec::new();
    let mut stack: Vec<(&Table, Vec<Segment>)> = vec![(&*root, Vec::new())];
    while let Some((table, path)) = stack.pop() {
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
        if !path.is_empty() && !table.is_dotted() {
            paths.push(path);
        }
        stack.extend(children.into_iter().rev());
    }
    let mut position: isize = 0;
    for path in paths {
        position = position.saturating_add(1);
        if let Some(table) = table_at_mut(root, &path) {
            table.set_position(Some(position));
        }
    }
}
