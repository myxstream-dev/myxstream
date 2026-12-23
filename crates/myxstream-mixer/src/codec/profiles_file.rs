//! The `mixer-profiles.toml` codec.
//!
//! **Memory.** The document tree costs up
//! to about 1.46 KB per item whatever the file's length (the worst shape is
//! a table header near the parser's 80-key limit, `[x.k<n>.a.….a]`: an
//! implicit table per segment, the `[` amortised over 79 segments; the
//! derivation takes 1,500 B per item). So before parsing,
//! the load counts items ([`myxstream_core::toml_doc::count_items`]) and
//! refuses more than [`PROFILES_MAX_ITEMS`] with `size`; with
//! `mixer.toml`'s budget this keeps both documents' worst-case load under
//! 1 GiB. The byte cap is 6 MiB.
//! [`ProfilesDocument::update`] takes the new state by value and edits the
//! document in place: it copies neither the model nor the document. Every
//! rule a load enforces, the 2 MiB snapshot measure included, is checked
//! on the new state *before* the first edit, so a refused write leaves the
//! document untouched; the edit then cannot fail on a decoded document (if
//! it ever did, the document is poisoned and must be reread).
//! [`ProfilesDocument::updated`] instead builds a candidate document from a
//! borrowed state, copying the document and the state once each. A write
//! allocates the members it writes plus the output of
//! [`ProfilesDocument::to_bytes`], which stops at the byte cap and refuses
//! a file over either budget, so a written file always loads.

use std::borrow::Cow;

use myxstream_core::timestamp::Timestamp;
use myxstream_core::toml_doc::{
    LoadReason, TomlDocument, TomlLoadError, TomlScalar, TomlTable, TomlTableMut, TomlWriteError,
};

use super::CodecWriteError;
use super::check::{check_model, check_references, fail, is_audio_id, is_name, join};
use super::decode::{decode_lists, route_volume_repairs, take_system_pins, with_system_pins};
use super::fields::{
    ACTIVE_PROFILE_ID, CREATED_AT, ID, MIXES, NAME, PROFILE_KEYS, PROFILES, PROFILES_ROOT_KEYS,
    SAVED_AT, SNAPSHOT, SNAPSHOT_KEYS,
};
use super::measure::{SNAPSHOT_MAX_JSON_BYTES, snapshot_json_size};
use super::unknown;
use super::write::{put_str, write_list, write_lists, write_route_volume_repairs};
use crate::profiles::{MAX_PROFILE_NAME, MAX_PROFILES, Profile, Profiles};

/// The `mixer-profiles.toml` byte cap.
pub const PROFILES_MAX_BYTES: usize = 6 * 1024 * 1024;

/// The `mixer-profiles.toml` item budget. 64 profiles at
/// the structural maximum are about 483,000 to 520,000 items.
pub const PROFILES_MAX_ITEMS: usize = 560_000;

/// `mixer-profiles.toml` as loaded (or missing), with its profiles.
#[derive(Clone, Debug)]
pub struct ProfilesDocument {
    /// `None` until a missing file is first written.
    doc: Option<TomlDocument>,
    profiles: Profiles,
    /// Each profile whose snapshot's `system` row carried pins, with the
    /// pins the load dropped.
    discarded_system_pins: Vec<(String, Vec<String>)>,
    poisoned: bool,
}

impl ProfilesDocument {
    /// Decodes and validates `mixer-profiles.toml`. A snapshot without
    /// `channels` holds the System channel, as in `mixer.toml`,
    /// with the same fixed swatch.
    ///
    /// Timestamps are normalised to UTC (`Z`) in the decoded profiles;
    /// the file keeps its spelling until the profile changes.
    ///
    /// # Errors
    ///
    /// [`TomlLoadError`] with the load reason and the path of the
    /// first failing member: every profile's records first (`bounds`,
    /// `identity`, `size` for a snapshot over 2 MiB), then every reference
    /// (`reference`). No profile is skipped.
    pub fn parse(bytes: &[u8]) -> Result<Self, TomlLoadError> {
        let mut doc =
            TomlDocument::parse_with_items(bytes, PROFILES_MAX_BYTES, PROFILES_MAX_ITEMS)?;
        let (profiles, discarded) = decode(&doc.root())?;
        let repairs = profile_route_repairs(&doc.root(), &profiles)?;
        if repairs.iter().any(|rows| !rows.is_empty()) {
            doc.edit(|root| {
                let plan: Vec<Option<usize>> = (0..profiles.profiles.len()).map(Some).collect();
                let mut stored = root.tables(PROFILES, &plan)?;
                for (index, rows) in repairs.iter().enumerate() {
                    if rows.is_empty() {
                        continue;
                    }
                    let profile = profiles
                        .profiles
                        .get(index)
                        .ok_or(TomlWriteError::InvalidPlan)?;
                    let mut table = stored.get(index).ok_or(TomlWriteError::InvalidPlan)?;
                    let mut snapshot = table.table(SNAPSHOT)?.ok_or(TomlWriteError::InvalidPlan)?;
                    write_route_volume_repairs(&mut snapshot, &profile.snapshot, rows)?;
                }
                Ok::<(), TomlWriteError>(())
            })
            .map_err(|_| TomlLoadError::at_path(LoadReason::Bounds, "profiles"))?;
        }
        // The System channel holds no pins. The document loses them
        // too, so the next write leaves them out.
        if discarded.iter().any(|pins| !pins.is_empty()) {
            doc.edit(|root| {
                let plan: Vec<Option<usize>> = (0..profiles.profiles.len()).map(Some).collect();
                let mut stored = root.tables(PROFILES, &plan)?;
                for (index, pins) in discarded.iter().enumerate() {
                    if pins.is_empty() {
                        continue;
                    }
                    let profile = profiles
                        .profiles
                        .get(index)
                        .ok_or(TomlWriteError::InvalidPlan)?;
                    let mut table = stored.get(index).ok_or(TomlWriteError::InvalidPlan)?;
                    let mut snapshot = table.table(SNAPSHOT)?.ok_or(TomlWriteError::InvalidPlan)?;
                    let old = with_system_pins(&profile.snapshot, pins);
                    write_lists(&mut snapshot, Some(&old), &profile.snapshot)?;
                }
                Ok::<(), TomlWriteError>(())
            })
            .map_err(|_| TomlLoadError::at_path(LoadReason::Bounds, "profiles"))?;
        }
        let discarded_system_pins = profiles
            .profiles
            .iter()
            .zip(discarded)
            .filter(|(_, pins)| !pins.is_empty())
            .map(|(profile, pins)| (profile.id.clone(), pins)) // clone: the report names each profile.
            .collect();
        Ok(Self {
            doc: Some(doc),
            profiles,
            discarded_system_pins,
            poisoned: false,
        })
    }

    /// A missing file: no profiles and no active profile. Nothing
    /// is on disk until a profile mutation writes it.
    #[must_use]
    pub fn missing() -> Self {
        Self {
            doc: None,
            profiles: Profiles::default(),
            discarded_system_pins: Vec::new(),
            poisoned: false,
        }
    }

    /// The decoded profiles.
    #[must_use]
    pub fn profiles(&self) -> &Profiles {
        &self.profiles
    }

    /// Each profile whose snapshot's `system` row carried pins, by id, with
    /// the pins the load dropped (the System channel holds
    /// no pins), in file order.
    #[must_use]
    pub fn discarded_system_pins(&self) -> &[(String, Vec<String>)] {
        &self.discarded_system_pins
    }

    /// The unknown members the document retains.
    #[must_use]
    pub fn unknown_members(&self) -> usize {
        let Some(doc) = &self.doc else {
            return 0;
        };
        let root = doc.root();
        let mut count = root.unknown_count(PROFILES_ROOT_KEYS);
        for profile in unknown::elements(&root, PROFILES) {
            count += profile.unknown_count(PROFILE_KEYS);
            if let Some(snapshot) = profile.get_table(SNAPSHOT).ok().flatten() {
                count += snapshot.unknown_count(SNAPSHOT_KEYS) + unknown::in_lists(&snapshot);
            }
        }
        count
    }

    /// Writes `profiles` into the document (see the module documentation
    /// for the memory bound). Only what differs from the loaded state
    /// changes. Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`CodecWriteError::Invalid`] with the reason and path a load would
    /// report (a snapshot over 2 MiB, counting the unknown members the
    /// stored profile keeps, is `size` at `profiles[i].snapshot`);
    /// nothing changed. [`CodecWriteError::Poisoned`] after an earlier write
    /// failed part-way.
    pub fn update(&mut self, mut new: Profiles) -> Result<bool, CodecWriteError> {
        if self.poisoned {
            return Err(CodecWriteError::Poisoned);
        }
        detach_outputs(&mut new);
        if new == self.profiles {
            return Ok(false);
        }
        self.admit(&new)?;
        if let Err(error) = write_document(&mut self.doc, &self.profiles, &new) {
            self.poisoned = true;
            return Err(error.into());
        }
        self.profiles = new;
        Ok(true)
    }

    /// The document that a copy of this one holds after
    /// [`ProfilesDocument::update`] with a copy of `new`, built from the
    /// borrowed state: it copies the document tree and `new` once each,
    /// never the loaded profiles, and leaves `self` unchanged. A refused
    /// state copies nothing unless it carries attached outputs; an unchanged
    /// one returns a copy of `self`.
    ///
    /// # Errors
    ///
    /// As [`ProfilesDocument::update`]; the failed candidate is dropped, so
    /// nothing is poisoned.
    pub fn updated(&self, new: &Profiles) -> Result<Self, CodecWriteError> {
        if self.poisoned {
            return Err(CodecWriteError::Poisoned);
        }
        let new = if has_attached_outputs(new) {
            let mut detached = new.clone(); // clone: a snapshot is stored without attached outputs.
            detach_outputs(&mut detached);
            Cow::Owned(detached)
        } else {
            Cow::Borrowed(new)
        };
        if *new == self.profiles {
            return Ok(self.clone()); // clone: the candidate of an unchanged state is this document.
        }
        self.admit(&new)?;
        let mut doc = self.doc.clone(); // clone: the candidate's edit leaves the loaded tree untouched.
        write_document(&mut doc, &self.profiles, &new)?;
        Ok(Self {
            doc,
            // The candidate owns the state it holds: the one copy of `new`.
            profiles: new.into_owned(),
            // A load's report; the candidate is a write, not a load.
            discarded_system_pins: Vec::new(),
            poisoned: false,
        })
    }

    /// Every rule a load enforces, over `new`, before any edit.
    fn admit(&self, new: &Profiles) -> Result<(), CodecWriteError> {
        check_profiles(new).map_err(CodecWriteError::Invalid)?;
        let root = self.doc.as_ref().map(TomlDocument::root);
        check_sizes(new, &self.profiles, root.as_ref()).map_err(CodecWriteError::Invalid)
    }

    /// Serialises the document, at most 6 MiB. A missing file that was
    /// never updated serialises as the canonical empty store.
    ///
    /// # Errors
    ///
    /// [`CodecWriteError::Toml`] when the file would break a limit;
    /// [`CodecWriteError::Poisoned`] after a failed write.
    pub fn to_bytes(&self) -> Result<Vec<u8>, CodecWriteError> {
        if self.poisoned {
            return Err(CodecWriteError::Poisoned);
        }
        match &self.doc {
            Some(doc) => Ok(doc.to_bytes()?),
            None => Ok(
                TomlDocument::new_with_items(PROFILES_MAX_BYTES, PROFILES_MAX_ITEMS).to_bytes()?,
            ),
        }
    }
}

/// Whether any snapshot holds an attached output, which a write drops.
fn has_attached_outputs(profiles: &Profiles) -> bool {
    profiles.profiles.iter().any(|profile| {
        profile
            .snapshot
            .mixes
            .iter()
            .any(|mix| !mix.outputs.is_empty())
    })
}

/// The stored form of a state: attached outputs are runtime observations
/// and are not part of a snapshot.
fn detach_outputs(profiles: &mut Profiles) {
    for profile in &mut profiles.profiles {
        for mix in &mut profile.snapshot.mixes {
            mix.outputs.clear();
        }
    }
}

/// Writes `new` over the loaded state `loaded` into `doc`, creating the
/// document of a missing file first.
fn write_document(
    doc: &mut Option<TomlDocument>,
    loaded: &Profiles,
    new: &Profiles,
) -> Result<(), TomlWriteError> {
    if let Some(doc) = doc {
        doc.edit(|root| write_profiles(root, Some(loaded), new))
    } else {
        let created = doc.insert(TomlDocument::new_with_items(
            PROFILES_MAX_BYTES,
            PROFILES_MAX_ITEMS,
        ));
        created.edit(|root| write_profiles(root, None, new))
    }
}

fn profile_route_repairs(
    root: &TomlTable<'_>,
    profiles: &Profiles,
) -> Result<Vec<Vec<usize>>, TomlLoadError> {
    let Some(stored) = root.get_tables(PROFILES)? else {
        return Ok(Vec::new());
    };
    let mut repairs = Vec::with_capacity(stored.len());
    for index in 0..stored.len() {
        let table = stored.get(index).ok_or_else(|| root.invalid(PROFILES))??;
        let snapshot = table
            .get_table(SNAPSHOT)?
            .ok_or_else(|| table.invalid(SNAPSHOT))?;
        let model = profiles
            .profiles
            .get(index)
            .ok_or_else(|| root.invalid(PROFILES))?;
        repairs.push(route_volume_repairs(&snapshot, &model.snapshot)?);
    }
    Ok(repairs)
}

/// A `Timestamp` in its UTC form, `None` if `text` is not one: RFC
/// 3339 with an offset, year 0001…9999, at most 9 fractional digits.
fn normalise_timestamp(text: &str) -> Option<(Timestamp, String)> {
    let fraction = text.split_once('.').map_or(0, |(_, rest)| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    });
    if text.len() > 64 || fraction > 9 {
        return None;
    }
    let parsed = Timestamp::parse(text).ok()?;
    let utc = Timestamp::new(parsed.as_datetime().checked_to_utc()?.into()).ok()?;
    if !(1..=9999).contains(&utc.as_datetime().year()) {
        return None;
    }
    let spelled = utc.format_rfc3339().ok()?;
    Some((utc, spelled))
}

/// The profiles, with the System pins each snapshot dropped (one entry per
/// profile, in file order).
fn decode(root: &TomlTable<'_>) -> Result<(Profiles, Vec<Vec<String>>), TomlLoadError> {
    let active_profile_id = root.get_str(ACTIVE_PROFILE_ID)?.map(str::to_owned);
    if active_profile_id
        .as_deref()
        .is_some_and(|id| !is_audio_id(id))
    {
        return Err(root.invalid(ACTIVE_PROFILE_ID));
    }
    let mut profiles = Profiles {
        active_profile_id,
        profiles: Vec::new(),
    };
    let Some(list) = root.get_tables(PROFILES)? else {
        check_active(&profiles)?;
        return Ok((profiles, Vec::new()));
    };
    if list.len() > MAX_PROFILES {
        return Err(root.invalid(PROFILES));
    }
    let mut discarded = Vec::with_capacity(list.len());
    // Step 5 for every profile (records, identity, size), in order.
    for index in 0..list.len() {
        let Some(element) = list.get(index) else {
            break;
        };
        let element = element?;
        let (profile, pins) = decode_profile(&element)?;
        if profiles.profiles.iter().any(|item| item.id == profile.id) {
            return Err(element.fault(LoadReason::Identity, ID));
        }
        profiles.profiles.push(profile);
        discarded.push(pins);
    }
    // Step 6: references of every snapshot, then the active profile.
    for (index, profile) in profiles.profiles.iter().enumerate() {
        check_references(&profile.snapshot, &snapshot_path(index))?;
        if profile.snapshot.validate().is_err() {
            return Err(fail(LoadReason::Bounds, snapshot_path(index)));
        }
    }
    check_active(&profiles)?;
    Ok((profiles, discarded))
}

fn snapshot_path(index: usize) -> String {
    format!("{PROFILES}[{index}].{SNAPSHOT}")
}

fn check_active(profiles: &Profiles) -> Result<(), TomlLoadError> {
    match &profiles.active_profile_id {
        Some(id) if !profiles.profiles.iter().any(|item| &item.id == id) => {
            Err(fail(LoadReason::Reference, ACTIVE_PROFILE_ID.to_owned()))
        }
        _ => Ok(()),
    }
}

/// One profile, with the pins its snapshot's `system` row carried (dropped).
fn decode_profile(table: &TomlTable<'_>) -> Result<(Profile, Vec<String>), TomlLoadError> {
    let id = table.get_str(ID)?.ok_or_else(|| table.invalid(ID))?;
    if !is_audio_id(id) {
        return Err(table.invalid(ID));
    }
    let name = table.get_str(NAME)?.ok_or_else(|| table.invalid(NAME))?;
    if !is_name(name, MAX_PROFILE_NAME) {
        return Err(table.invalid(NAME));
    }
    let created = table
        .get_str(CREATED_AT)?
        .and_then(normalise_timestamp)
        .ok_or_else(|| table.invalid(CREATED_AT))?;
    let saved = table
        .get_str(SAVED_AT)?
        .and_then(normalise_timestamp)
        .ok_or_else(|| table.invalid(SAVED_AT))?;
    if saved.0 < created.0 {
        return Err(table.invalid(SAVED_AT));
    }
    let stored = table
        .get_table(SNAPSHOT)?
        .ok_or_else(|| table.invalid(SNAPSHOT))?;
    let mut snapshot = decode_lists(&stored, false)?;
    let pins = take_system_pins(&mut snapshot);
    if snapshot.mixes.is_empty() {
        return Err(stored.invalid(MIXES));
    }
    if snapshot_json_size(&snapshot, Some(&stored)) > SNAPSHOT_MAX_JSON_BYTES {
        return Err(stored.fault_here(LoadReason::Size));
    }
    Ok((
        Profile {
            id: id.to_owned(),
            name: name.to_owned(),
            created_at: created.1,
            saved_at: saved.1,
            snapshot,
        },
        pins,
    ))
}

/// Every load rule over a whole new state, except the snapshot size (which
/// needs the stored tables, [`check_sizes`]).
fn check_profiles(profiles: &Profiles) -> Result<(), TomlLoadError> {
    if let Some(id) = &profiles.active_profile_id
        && !is_audio_id(id)
    {
        return Err(fail(LoadReason::Bounds, ACTIVE_PROFILE_ID.to_owned()));
    }
    if profiles.profiles.len() > MAX_PROFILES {
        return Err(fail(LoadReason::Bounds, PROFILES.to_owned()));
    }
    for (index, profile) in profiles.profiles.iter().enumerate() {
        let path = format!("{PROFILES}[{index}]");
        if !is_audio_id(&profile.id) {
            return Err(fail(LoadReason::Bounds, join(&path, ID)));
        }
        if !is_name(&profile.name, MAX_PROFILE_NAME) {
            return Err(fail(LoadReason::Bounds, join(&path, NAME)));
        }
        let created = normalise_timestamp(&profile.created_at)
            .ok_or_else(|| fail(LoadReason::Bounds, join(&path, CREATED_AT)))?;
        let saved = normalise_timestamp(&profile.saved_at)
            .ok_or_else(|| fail(LoadReason::Bounds, join(&path, SAVED_AT)))?;
        if saved.0 < created.0 {
            return Err(fail(LoadReason::Bounds, join(&path, SAVED_AT)));
        }
        let snapshot = snapshot_path(index);
        check_model(&profile.snapshot, &snapshot)?;
        if profile.snapshot.mixes.is_empty() {
            return Err(fail(LoadReason::Bounds, join(&snapshot, MIXES)));
        }
        if profiles
            .profiles
            .iter()
            .take(index)
            .any(|item| item.id == profile.id)
        {
            return Err(fail(LoadReason::Identity, join(&path, ID)));
        }
    }
    check_active(profiles)
}

/// The 2 MiB rule for every snapshot the write changes, measured with the
/// unknown members its stored table keeps (as the load will measure it).
fn check_sizes(
    new: &Profiles,
    old: &Profiles,
    root: Option<&TomlTable<'_>>,
) -> Result<(), TomlLoadError> {
    let stored_list = root.map_or_else(Vec::new, |root| unknown::elements(root, PROFILES));
    for (index, profile) in new.profiles.iter().enumerate() {
        let previous = old.profiles.iter().position(|item| item.id == profile.id);
        if previous
            .and_then(|at| old.profiles.get(at))
            .map(|item| &item.snapshot)
            == Some(&profile.snapshot)
        {
            continue;
        }
        let stored = previous
            .and_then(|at| stored_list.get(at))
            .and_then(|table| table.get_table(SNAPSHOT).ok().flatten());
        if snapshot_json_size(&profile.snapshot, stored.as_ref()) > SNAPSHOT_MAX_JSON_BYTES {
            return Err(fail(LoadReason::Size, snapshot_path(index)));
        }
    }
    Ok(())
}

fn write_profiles(
    root: &mut TomlTableMut<'_>,
    old: Option<&Profiles>,
    new: &Profiles,
) -> Result<(), TomlWriteError> {
    let old_active = old.map(|o| o.active_profile_id.as_deref());
    let new_active = new.active_profile_id.as_deref();
    if old_active != Some(new_active) {
        match new_active {
            Some(id) => {
                root.set(ACTIVE_PROFILE_ID, TomlScalar::String(id))?;
            }
            None => {
                root.remove(ACTIVE_PROFILE_ID)?;
            }
        }
    }
    write_list(
        root,
        PROFILES,
        old.map(|o| o.profiles.as_slice()),
        &new.profiles,
        false,
        |old, new| old.id == new.id,
        write_profile,
    )
}

fn write_profile(
    table: &mut TomlTableMut<'_>,
    old: Option<&Profile>,
    new: &Profile,
) -> Result<(), TomlWriteError> {
    put_str(table, ID, old.map(|o| o.id.as_str()), &new.id)?;
    put_str(table, NAME, old.map(|o| o.name.as_str()), &new.name)?;
    // Written as UTC Z; checked valid before the edit.
    let created = normalise_timestamp(&new.created_at).map(|(_, spelled)| spelled);
    let saved = normalise_timestamp(&new.saved_at).map(|(_, spelled)| spelled);
    put_str(
        table,
        CREATED_AT,
        old.map(|o| o.created_at.as_str()),
        created.as_deref().unwrap_or(&new.created_at),
    )?;
    put_str(
        table,
        SAVED_AT,
        old.map(|o| o.saved_at.as_str()),
        saved.as_deref().unwrap_or(&new.saved_at),
    )?;
    if old.map(|o| &o.snapshot) != Some(&new.snapshot) {
        let mut snapshot = table.table_or_insert(SNAPSHOT)?;
        write_lists(&mut snapshot, old.map(|o| &o.snapshot), &new.snapshot)?;
    }
    Ok(())
}

#[cfg(test)]
mod updated_oracle;
