//! Bytes → [`DeckState`]: types and values of every known member, record
//! by record (load steps 1–4); [`DeckState::validate`] runs the rest.

use std::collections::BTreeMap;

use myxstream_core::values::{ColorOrTheme, Id};
use serde_json::{Map, Value};

use super::recovery::{
    Source, contain_control_identities, contained, projected_control, synthetic_id,
};
use super::validate::{
    Site, check_collection_references, check_control_fields, check_device, check_page_fields,
};
use super::{
    ActionRef, Appearance, Background, BundleSource, Collection, Context, Control, DeckState,
    Device, DialBank, Gesture, GestureKind, Gestures, Layout, ObservedDescriptor, Page, Profile,
    Rule, State, StateImage, StateIndex, TouchscreenSide, Unplaced, black,
};
use crate::codec::fields::{self, Fields, FromJson, StringEnum, bounded, charge};
use crate::codec::json::Budget;
use crate::codec::values::{Fit, Int, Revision};
use crate::codec::{LoadError, LoadReason};
use crate::containers::{ChildSlot, ContainerData, Controller, DelayMs, Delays, SwitchList};

impl StringEnum for Controller {
    fn parse_str(text: &str) -> Option<Self> {
        match text {
            "Keypad" => Some(Self::Keypad),
            "Encoder" => Some(Self::Encoder),
            "Neo" => Some(Self::Neo),
            _ => None,
        }
    }

    fn spelling(self) -> &'static str {
        match self {
            Self::Keypad => "Keypad",
            Self::Encoder => "Encoder",
            Self::Neo => "Neo",
        }
    }
}

impl FromJson for StateImage {
    fn from_json(value: Value) -> Option<Self> {
        match value {
            Value::String(text) => Self::new(text),
            _ => None,
        }
    }
}

impl FromJson for super::Serial {
    fn from_json(value: Value) -> Option<Self> {
        match value {
            Value::String(text) => Self::new(text),
            _ => None,
        }
    }
}

impl FromJson for super::DescriptorId {
    fn from_json(value: Value) -> Option<Self> {
        match value {
            Value::String(text) => Self::new(text),
            _ => None,
        }
    }
}

impl DeckState {
    /// Decodes `C/deck-state.json` and validates it (load steps 1–7 of the
    /// module documentation). The result is not persistable until
    /// [`super::Decoded::admit`] runs deckd's steps.
    ///
    /// # Errors
    ///
    /// [`LoadError`] with the first failing step's reason.
    pub fn decode(bytes: &[u8]) -> Result<super::Decoded, LoadError> {
        Self::decode_within(bytes, crate::codec::DECK_STATE_PARSE_BUDGET)
    }

    /// [`DeckState::decode`] within a heap budget of `budget` bytes, which
    /// the parse and the typed decode charge together (`size` past it).
    ///
    /// # Errors
    ///
    /// As [`DeckState::decode`].
    pub fn decode_within(bytes: &[u8], budget: usize) -> Result<super::Decoded, LoadError> {
        Self::decode_within_cost(bytes, budget).1
    }

    /// The highest allocation charge admitted by a bounded decode, with its
    /// outcome. A refused crossing charge is not allocation work and is not
    /// included in the returned peak.
    pub(crate) fn decode_within_cost(
        bytes: &[u8],
        limit: usize,
    ) -> (usize, Result<super::Decoded, LoadError>) {
        let mut budget = Budget::new(limit);
        let outcome = decode_charged(bytes, &mut budget, None);
        (budget.admitted_peak(), outcome)
    }

    /// Decode a stored catalogue, isolating malformed control records.
    ///
    /// # Errors
    ///
    /// An unreadable file or a failure outside a recoverable control.
    pub fn decode_stored(bytes: &[u8], budget: usize) -> Result<super::Decoded, LoadError> {
        Self::decode_stored_cost(bytes, budget).1
    }

    pub(super) fn decode_stored_cost(
        bytes: &[u8],
        limit: usize,
    ) -> (usize, Result<super::Decoded, LoadError>) {
        let mut budget = Budget::new(limit);
        let mut source = Source::new(bytes);
        let result = decode_charged(bytes, &mut budget, Some(&mut source));
        (budget.admitted_peak(), result)
    }

    pub(super) fn decode_for_commit(
        bytes: &[u8],
        state: &Self,
    ) -> Result<super::Decoded, LoadError> {
        let records = super::recovery::retained_records(state);
        if records.is_empty() {
            return Self::decode(bytes);
        }
        let mut source = Source::for_commit(bytes, records)?;
        let mut budget = Budget::new(crate::codec::DECK_STATE_PARSE_BUDGET);
        decode_charged(bytes, &mut budget, Some(&mut source))
    }

    /// The root `revision` of a `deck-state.json` that is one strict JSON
    /// text within its byte cap and parse budget, whether or not
    /// the rest of it passes validation (absent reads as 0).
    /// `None` when the text is over its cap, not strict JSON, not an
    /// object, or its `revision` is not a `Revision`. The offline restore
    /// raises a restored catalogue above it, so any
    /// readable revision is a floor: reading one never lowers anything.
    #[must_use]
    pub fn stored_revision(bytes: &[u8]) -> Option<Revision> {
        if bytes.len() > super::DECK_STATE_MAX_BYTES {
            return None;
        }
        let root = crate::codec::parse_member(bytes, crate::codec::DECK_STATE_PARSE_BUDGET).ok()?;
        match root.as_object()?.get("revision") {
            None => Some(Revision::ZERO),
            Some(value) => value.as_i64().and_then(Revision::new),
        }
    }

    /// The peak heap a decode of `bytes` charges, with its outcome, for
    /// budget checks and tests.
    pub fn decode_cost(bytes: &[u8]) -> (usize, Result<super::Decoded, LoadError>) {
        let mut budget = Budget::new(usize::MAX);
        let outcome = decode_charged(bytes, &mut budget, None);
        (budget.peak(), outcome)
    }
}

/// The load: parse, typed decode (counts checked before any array is
/// converted, every typed allocation charged), then `validate`, which is
/// charged a per-control id-set entry and the lazy writer's headroom
/// ([`super::ENCODE_HEADROOM`]). The `load_memory` test proves the whole
/// load stays within the charge under an address-space limit.
fn decode_charged(
    bytes: &[u8],
    b: &mut Budget,
    mut source: Option<&mut Source<'_>>,
) -> Result<super::Decoded, LoadError> {
    let mut root = crate::codec::read_root(bytes, super::DECK_STATE_MAX_BYTES, b)?;
    let markers = root.take(super::recovery::CONTROL_MARKERS);
    if let Some(source) = source.as_deref_mut() {
        source.load_markers(markers);
    }
    let revision = root.or("revision", Revision::ZERO)?;
    let mut devices = id_map(
        b,
        root.object_or_empty("devices")?,
        "devices",
        super::MAX_DEVICES,
        source.as_deref_mut(),
        |b, fields, path, id, source| {
            let result = fields.and_then(|fields| device(fields, id));
            let result = result.and_then(|record| {
                if source.is_some() {
                    check_device(&record, path)?;
                }
                Ok(record)
            });
            contained(result, b, source, path, |source, invalid| {
                let serial = source
                    .member(path, "serial")
                    .and_then(super::Serial::new)
                    .or_else(|| super::Serial::new(id.as_str()))
                    .ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
                let descriptor_id = super::DescriptorId::new("unsupported-0000-0000")
                    .ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
                Ok(Device {
                    invalid: Some(invalid),
                    serial,
                    descriptor_id,
                    virtual_device: false,
                    virtual_generation: Revision::ZERO,
                    observed_descriptor: None,
                    extra: Map::new(),
                })
            })
        },
    )?;
    assign_recovery_serials(&mut devices)?;
    let collections = id_map(
        b,
        root.object_or_empty("collections")?,
        "collections",
        super::MAX_DEVICES,
        source,
        |b, fields, path, id, mut source| {
            let record = devices.get(id);
            let result =
                fields.and_then(|fields| collection(b, fields, record, source.as_deref_mut()));
            let result = result.and_then(|collection| {
                if source.is_some() {
                    if record.is_none() {
                        return Err(LoadError::at(LoadReason::Reference, path));
                    }
                    check_collection_references(&collection, path)?;
                    super::encode::check_collection_size(id, &collection)?;
                }
                Ok(collection)
            });
            contained(result, b, source, path, |_, invalid| {
                Ok(Collection {
                    invalid: Some(invalid),
                    ..Collection::default()
                })
            })
            .map(std::sync::Arc::new)
        },
    )?;
    let mut state = DeckState {
        revision,
        devices,
        collections,
        extra: root.rest(),
    };
    state.materialize_default_profiles();
    charge(b, super::ENCODE_HEADROOM)?;
    state.validate()?;
    Ok(super::Decoded(state))
}

/// A damaged virtual serial cannot address a device or collide with a
/// healthy deck's serial in discovery or in the wire snapshot.
fn assign_recovery_serials(devices: &mut BTreeMap<Id, Device>) -> Result<(), LoadError> {
    let malformed_serial = |device: &Device| {
        device.invalid.as_ref().is_some_and(|record| {
            let error = record.error();
            error.reason() == LoadReason::Identity
                && error.path().is_some_and(|path| path.ends_with(".serial"))
        })
    };
    if !devices.values().any(malformed_serial) {
        return Ok(());
    }
    let mut used = devices
        .values()
        .filter(|device| !malformed_serial(device))
        .map(|device| device.serial.as_str().to_owned())
        .collect::<std::collections::HashSet<_>>();
    for (id, device) in devices
        .iter_mut()
        .filter(|(_, device)| malformed_serial(device))
    {
        let path = fields::join("devices", id.as_str());
        let mut serial = synthetic_id(&path)?.as_str().to_owned();
        while used.contains(&serial) {
            serial.push('-');
        }
        // clone: reserve the serial for the next recovery row and store it on this device.
        used.insert(serial.clone());
        device.serial =
            super::Serial::new(serial).ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
    }
    Ok(())
}

/// A map keyed by `Id`, at most `max` entries (`bounds` at
/// `path`, checked first), decoded in document order. Each entry is
/// charged twice its size (B-tree node slack).
fn id_map<T>(
    b: &mut Budget,
    members: Map<String, Value>,
    path: &str,
    max: usize,
    mut source: Option<&mut Source<'_>>,
    mut decode: impl FnMut(
        &mut Budget,
        Result<Fields, LoadError>,
        &str,
        &Id,
        Option<&mut Source<'_>>,
    ) -> Result<T, LoadError>,
) -> Result<BTreeMap<Id, T>, LoadError> {
    if members.len() > max {
        return Err(LoadError::at(LoadReason::Bounds, path));
    }
    charge(
        b,
        members
            .len()
            .saturating_mul(2 * (size_of::<Id>() + size_of::<T>())),
    )?;
    let mut map = BTreeMap::new();
    let reserved: std::collections::HashSet<_> = members
        .keys()
        .filter_map(|key| Id::new(key.as_str()).ok())
        .collect();
    for (key, value) in members {
        let (id, member_path, fields) = if let Ok(id) = Id::new(key.as_str()) {
            let member_path = fields::join(path, id.as_str());
            // clone: the fields decoder and the containing record share the member path.
            let fields = Fields::new(value, member_path.clone());
            (id, member_path, fields)
        } else {
            let source = source
                .as_deref_mut()
                .ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
            // Use the same projection for a device and its corresponding collection.
            let mut id = synthetic_id(&key)?;
            let mut attempt = 0;
            while reserved.contains(&id) || map.contains_key(&id) {
                attempt += 1;
                id = synthetic_id(&format!("{attempt}:{key}"))?;
            }
            let member_path = fields::join(path, id.as_str());
            // clone: the source owns the key alias beyond decoding this entry.
            source.alias_key(member_path.clone(), key);
            let fields = Err(LoadError::at(LoadReason::Identity, &member_path));
            (id, member_path, fields)
        };
        let record = decode(b, fields, &member_path, &id, source.as_deref_mut())?;
        map.insert(id, record);
    }
    Ok(map)
}

/// The record's required `id` member, which must equal its map key.
fn keyed_id(fields: &mut Fields, key: &Id) -> Result<(), LoadError> {
    let id: Id = fields.required("id")?;
    if &id == key {
        Ok(())
    } else {
        Err(LoadError::at(
            LoadReason::Identity,
            fields.member_path("id"),
        ))
    }
}

/// A raw array element at `path[at]`, as an object.
fn element(value: Value, path: &str, at: usize) -> Result<Fields, LoadError> {
    Fields::new(value, fields::index(path, at))
}

fn device(mut fields: Fields, key: &Id) -> Result<Device, LoadError> {
    keyed_id(&mut fields, key)?;
    let virtual_device = fields.or("virtual", false)?;
    let serial = fields.required("serial").map_err(|error| {
        if virtual_device {
            LoadError::at(LoadReason::Identity, fields.member_path("serial"))
        } else {
            error
        }
    })?;
    let descriptor_id = fields.required("descriptor_id")?;
    let virtual_generation = fields.or("virtual_generation", Revision::ZERO)?;
    let observed_descriptor = match fields.take_optional("observed_descriptor") {
        None => None,
        Some(value) => Some(observed(Fields::new(
            value,
            fields.member_path("observed_descriptor"),
        )?)?),
    };
    Ok(Device {
        invalid: None,
        serial,
        descriptor_id,
        virtual_device,
        virtual_generation,
        observed_descriptor,
        extra: fields.rest(),
    })
}

fn observed(mut fields: Fields) -> Result<ObservedDescriptor, LoadError> {
    let id = fields.required("id")?;
    let name = fields.required("name")?;
    let vid = fields.required("vid")?;
    let pid = fields.required("pid")?;
    let key_cols = fields.required("key_cols")?;
    let key_rows = fields.required("key_rows")?;
    let key_px = fields.required("key_px")?;
    let dials = fields.required("dials")?;
    let touch_strip = fields.required("touch_strip")?;
    let is_visual = fields.required("is_visual")?;
    let key_image_format = fields.required("key_image_format")?;
    let [key_flip_horizontal, key_flip_vertical] = match fields.take_required("key_flip")? {
        Value::Array(items) => match items.as_slice() {
            [Value::Bool(horizontal), Value::Bool(vertical)] => [*horizontal, *vertical],
            _ => return Err(fields.invalid("key_flip")),
        },
        _ => return Err(fields.invalid("key_flip")),
    };
    let key_rotation = fields.required("key_rotation")?;
    let touchscreen_size = match fields.take_optional("touchscreen_size") {
        None => None,
        Some(Value::Array(items)) => match <[Value; 2]>::try_from(items) {
            Ok([width, height]) => Some([
                TouchscreenSide::from_json(width)
                    .ok_or_else(|| fields.invalid("touchscreen_size"))?,
                TouchscreenSide::from_json(height)
                    .ok_or_else(|| fields.invalid("touchscreen_size"))?,
            ]),
            Err(_) => return Err(fields.invalid("touchscreen_size")),
        },
        Some(_) => return Err(fields.invalid("touchscreen_size")),
    };
    Ok(ObservedDescriptor {
        id,
        name,
        vid,
        pid,
        key_cols,
        key_rows,
        key_px,
        dials,
        touch_strip,
        is_visual,
        key_image_format,
        key_flip_horizontal,
        key_flip_vertical,
        key_rotation,
        touchscreen_size,
        extra: fields.rest(),
    })
}

fn collection(
    b: &mut Budget,
    mut fields: Fields,
    device: Option<&Device>,
    mut source: Option<&mut Source<'_>>,
) -> Result<Collection, LoadError> {
    let profiles_path = fields.member_path("profiles");
    let mut names = std::collections::HashSet::new();
    let profiles = id_map(
        b,
        fields.object_or_empty("profiles")?,
        &profiles_path,
        super::MAX_PROFILES,
        source.as_deref_mut(),
        |b, fields, path, key, mut source| {
            let result =
                fields.and_then(|fields| profile(b, fields, key, device, source.as_deref_mut()));
            let result = result.and_then(|profile| {
                if source.is_some()
                    && !names.insert(crate::casefold::casefold(profile.name.as_str()))
                {
                    return Err(LoadError::at(
                        LoadReason::Identity,
                        fields::join(path, "name"),
                    ));
                }
                Ok(profile)
            });
            contained(result, b, source, path, |source, invalid| {
                let name = source
                    .member(path, "name")
                    .and_then(crate::codec::values::Name::new)
                    .or_else(|| crate::codec::values::Name::new("Unavailable profile"))
                    .ok_or_else(|| LoadError::at(LoadReason::Bounds, path))?;
                let page = Page {
                    invalid: None,
                    id: synthetic_id(path)?,
                    name: None,
                    keys: Vec::new(),
                    dials: Vec::new(),
                    infobar: None,
                    appearance: Appearance::default(),
                    extra: Map::new(),
                };
                Ok(Profile {
                    invalid: Some(invalid),
                    name,
                    revision: Revision::ZERO,
                    layout: Layout {
                        pages: vec![page],
                        unplaced: Vec::new(),
                        extra: Map::new(),
                    },
                    bundle_source: None,
                    extra: Map::new(),
                })
            })
        },
    )?;
    let (profile_order, invalid_profile_order) =
        profile_order(b, &mut fields, &profiles, source.as_deref_mut())?;
    let selected_profile_id = optional_profile_key(&mut fields, "selected_profile_id", &profiles)?;
    let live_profile_id = optional_profile_key(&mut fields, "live_profile_id", &profiles)?;
    let live_page_id = fields.optional("live_page_id")?;
    let context = match fields.take("context") {
        None => Context::default(),
        Some(value) => context(
            b,
            Fields::new(value, fields.member_path("context"))?,
            &profiles,
            source,
        )?,
    };
    let infobar_filled = fields.or("infobar_filled", false)?;
    Ok(Collection {
        invalid: None,
        profiles,
        profile_order,
        invalid_profile_order,
        selected_profile_id,
        live_profile_id,
        live_page_id,
        context,
        infobar_filled,
        extra: fields.rest(),
    })
}

fn profile_order(
    b: &mut Budget,
    fields: &mut Fields,
    profiles: &BTreeMap<Id, Profile>,
    source: Option<&mut Source<'_>>,
) -> Result<(Vec<Id>, Option<super::RetainedRecord>), LoadError> {
    let items = match fields.take("profile_order") {
        None => {
            charge(b, profiles.len().saturating_mul(size_of::<Id>()))?;
            // clone: the order is a separate list of the same ids.
            return Ok((profiles.keys().cloned().collect(), None));
        }
        Some(Value::Array(items)) => items,
        Some(_) => return Err(fields.invalid("profile_order")),
    };
    let path = fields.member_path("profile_order");
    let Some(source) = source else {
        charge(b, items.len().saturating_mul(size_of::<Id>()))?;
        let order = fields::map_exact(items, |at, item| {
            item.as_str()
                .and_then(|key| profile_key(profiles, key))
                .ok_or_else(|| LoadError::at(LoadReason::Bounds, fields::index(&path, at)))
        })?;
        return Ok((order, None));
    };

    charge(b, profiles.len().saturating_mul(size_of::<Id>()))?;
    let listed = items.len();
    let mut order = Vec::with_capacity(profiles.len());
    for (at, item) in items.into_iter().enumerate() {
        let key = item
            .as_str()
            .ok_or_else(|| LoadError::at(LoadReason::Bounds, fields::index(&path, at)))?;
        let stored_id = profiles.iter().find_map(|(id, profile)| {
            let stored_key = profile
                .invalid
                .as_ref()
                .map_or(id.as_str(), |record| record.stored_key(id));
            (stored_key == key).then_some(id)
        });
        if let Some(id) = stored_id
            && !order.contains(id)
        {
            order.push(id.clone()); // clone: the repaired order owns each listed id.
        }
    }
    if order.len() == listed && order.len() == profiles.len() {
        return Ok((order, None));
    }

    let issue = source.retain(&path, LoadError::at(LoadReason::Reference, &path))?;
    charge(b, issue.raw().get().len())?;
    for id in profiles.keys() {
        if !order.contains(id) {
            order.push(id.clone()); // clone: the repaired order owns each omitted id.
        }
    }
    Ok((order, Some(issue)))
}

fn profile_key(profiles: &BTreeMap<Id, Profile>, key: &str) -> Option<Id> {
    Id::new(key).ok().or_else(|| {
        profiles.iter().find_map(|(id, profile)| {
            (profile.invalid.as_ref()?.stored_key(id) == key).then(|| id.clone()) // clone: selection owns the profile identity.
        })
    })
}

fn optional_profile_key(
    fields: &mut Fields,
    key: &str,
    profiles: &BTreeMap<Id, Profile>,
) -> Result<Option<Id>, LoadError> {
    fields
        .take_optional(key)
        .map(|value| {
            value
                .as_str()
                .and_then(|value| profile_key(profiles, value))
                .ok_or_else(|| fields.invalid(key))
        })
        .transpose()
}

fn context(
    b: &mut Budget,
    mut fields: Fields,
    profiles: &BTreeMap<Id, Profile>,
    mut source: Option<&mut Source<'_>>,
) -> Result<Context, LoadError> {
    let enabled = fields.or("enabled", false)?;
    let default_path = fields.member_path("default_profile_id");
    let mut default_profile_id = None;
    let default = fields.optional::<Id>("default_profile_id").and_then(|id| {
        if source.is_some()
            && id
                .as_ref()
                .is_some_and(|id| profiles.get(id).is_none_or(|p| p.invalid.is_some()))
        {
            return Err(LoadError::at(LoadReason::Reference, &default_path));
        }
        default_profile_id = id;
        Ok(None)
    });
    let invalid_default = contained(
        default,
        b,
        source.as_deref_mut(),
        &default_path,
        |_, invalid| Ok(Some(invalid)),
    )?;
    let path = fields.member_path("rules");
    let rules = fields.array_or_empty("rules")?;
    bounded::<Rule>(b, &rules, super::MAX_RULES, &path)?;
    let mut ids = std::collections::HashSet::new();
    let rules = fields::map_exact(rules, |at, value| {
        let rule_path = fields::index(&path, at);
        // clone: the fields reader owns its path while containment can reuse it.
        let result = Fields::new(value, rule_path.clone())
            .and_then(rule)
            .and_then(|rule| {
                if source.is_some() {
                    check_stored_rule(
                        &rule,
                        &rule_path,
                        &mut ids,
                        profiles,
                        default_profile_id.as_ref(),
                    )?;
                }
                Ok(rule)
            });
        contained(
            result,
            b,
            source.as_deref_mut(),
            &rule_path,
            |source, invalid| {
                let id = source
                    .member(&rule_path, "id")
                    .and_then(|value| Id::new(value).ok())
                    .filter(|id| ids.insert(id.as_str().to_owned()))
                    .map_or_else(|| synthetic_id(&rule_path), Ok)?;
                let name = source
                    .member(&rule_path, "name")
                    .and_then(crate::codec::values::Name::new)
                    .or_else(|| crate::codec::values::Name::new("Invalid rule"))
                    .ok_or_else(|| LoadError::at(LoadReason::Bounds, &rule_path))?;
                let application_class = crate::codec::values::Text::new("invalid")
                    .ok_or_else(|| LoadError::at(LoadReason::Bounds, &rule_path))?;
                Ok(Rule {
                    invalid: Some(invalid),
                    id,
                    name,
                    application_class,
                    profile_id: synthetic_id(&rule_path)?,
                    enabled: false,
                    priority: Int::clamped(0),
                    workspace: None,
                    extra: Map::new(),
                })
            },
        )
    })?;
    Ok(Context {
        invalid_default,
        enabled,
        default_profile_id,
        rules,
        extra: fields.rest(),
    })
}

fn check_stored_rule(
    rule: &Rule,
    path: &str,
    ids: &mut std::collections::HashSet<String>,
    profiles: &BTreeMap<Id, Profile>,
    default: Option<&Id>,
) -> Result<(), LoadError> {
    let failure = if !ids.insert(rule.id.as_str().to_owned()) {
        (LoadReason::Identity, "id")
    } else if crate::casefold::casefold(rule.application_class.as_str())
        == crate::context::SELF_CLASS
    {
        (LoadReason::Bounds, "application_class")
    } else if Some(&rule.profile_id) == default {
        (LoadReason::Bounds, "profile_id")
    } else if profiles
        .get(&rule.profile_id)
        .is_none_or(|p| p.invalid.is_some())
    {
        (LoadReason::Reference, "profile_id")
    } else {
        return Ok(());
    };
    Err(LoadError::at(failure.0, fields::join(path, failure.1)))
}

fn rule(mut fields: Fields) -> Result<Rule, LoadError> {
    Ok(Rule {
        invalid: None,
        id: fields.required("id")?,
        name: fields.required("name")?,
        application_class: fields.required("application_class")?,
        profile_id: fields.required("profile_id")?,
        enabled: fields.or("enabled", true)?,
        priority: fields.or("priority", Int::clamped(0))?,
        workspace: fields.optional("workspace")?,
        extra: fields.rest(),
    })
}

fn profile(
    b: &mut Budget,
    mut fields: Fields,
    key: &Id,
    device: Option<&Device>,
    source: Option<&mut Source<'_>>,
) -> Result<Profile, LoadError> {
    keyed_id(&mut fields, key)?;
    let name = fields.required("name")?;
    let revision = fields.or("revision", Revision::ZERO)?;
    let layout_value = fields.take_required("layout")?;
    let layout = layout(
        b,
        Fields::new(layout_value, fields.member_path("layout"))?,
        device,
        source,
    )?;
    let bundle_source = match fields.take_optional("bundle_source") {
        None => None,
        Some(value) => Some(bundle(Fields::new(
            value,
            fields.member_path("bundle_source"),
        )?)?),
    };
    Ok(Profile {
        invalid: None,
        name,
        revision,
        layout,
        bundle_source,
        extra: fields.rest(),
    })
}

fn bundle(mut fields: Fields) -> Result<BundleSource, LoadError> {
    Ok(BundleSource {
        installation_id: fields.required("installation_id")?,
        profile_name: fields.required("profile_name")?,
        device_type: fields.required("device_type")?,
        archive_sha256: fields.required("archive_sha256")?,
        readonly: fields.or("readonly", true)?,
        extra: fields.rest(),
    })
}

fn layout(
    b: &mut Budget,
    mut fields: Fields,
    device: Option<&Device>,
    mut source: Option<&mut Source<'_>>,
) -> Result<Layout, LoadError> {
    let pages_path = fields.member_path("pages");
    let Value::Array(pages) = fields.take_required("pages")? else {
        return Err(fields.invalid("pages"));
    };
    bounded::<Page>(b, &pages, super::MAX_PAGES, &pages_path)?;
    if source.is_some() && pages.is_empty() {
        return Err(LoadError::at(LoadReason::Bounds, &pages_path));
    }
    let mut ids = std::collections::HashSet::new();
    let pages = fields::map_exact(pages, |at, value| {
        let path = fields::index(&pages_path, at);
        // clone: the fields reader owns its path while containment can reuse it.
        let result = Fields::new(value, path.clone())
            .and_then(|fields| page(b, fields, source.as_deref_mut()));
        let result = result.and_then(|page| {
            if source.is_some() {
                check_page_fields(&page, device, &path)?;
                if !ids.insert(page.id.as_str().to_owned()) {
                    return Err(LoadError::at(
                        LoadReason::Identity,
                        fields::join(&path, "id"),
                    ));
                }
            }
            Ok(page)
        });
        contained(
            result,
            b,
            source.as_deref_mut(),
            &path,
            |source, invalid| {
                let id = source
                    .member(&path, "id")
                    .and_then(|id| Id::new(id).ok())
                    .filter(|id| ids.insert(id.as_str().to_owned()))
                    .map_or_else(|| synthetic_id(&path), Ok)?;
                let name = source
                    .member(&path, "name")
                    .and_then(crate::codec::values::Name::new);
                Ok(Page {
                    invalid: Some(invalid),
                    id,
                    name,
                    keys: Vec::new(),
                    dials: Vec::new(),
                    infobar: None,
                    appearance: Appearance::default(),
                    extra: Map::new(),
                })
            },
        )
    })?;
    let unplaced_path = fields.member_path("unplaced");
    let rows = fields.array_or_empty("unplaced")?;
    bounded::<Unplaced>(b, &rows, super::MAX_UNPLACED, &unplaced_path)?;
    let unplaced = fields::map_exact(rows, |at, value| {
        unplaced(
            b,
            element(value, &unplaced_path, at)?,
            source.as_deref_mut(),
        )
    })?;
    let mut layout = Layout {
        pages,
        unplaced,
        extra: fields.rest(),
    };
    if let Some(source) = source {
        let path = pages_path.strip_suffix(".pages").unwrap_or(&pages_path);
        contain_control_identities(&mut layout, path, source, b)?;
        for (at, row) in layout.unplaced.iter().enumerate() {
            if !layout.pages.iter().any(|page| page.id == row.page_id) {
                return Err(LoadError::at(
                    LoadReason::Reference,
                    format!("{unplaced_path}[{at}].page_id"),
                ));
            }
        }
    }
    Ok(layout)
}

fn page(
    b: &mut Budget,
    mut fields: Fields,
    mut source: Option<&mut Source<'_>>,
) -> Result<Page, LoadError> {
    let id = fields.required("id")?;
    let name = fields.optional("name")?;
    let keys = slots(
        b,
        &mut fields,
        "keys",
        Controller::Keypad,
        source.as_deref_mut(),
    )?;
    let dials = slots(
        b,
        &mut fields,
        "dials",
        Controller::Encoder,
        source.as_deref_mut(),
    )?;
    let infobar = match fields.take_optional("infobar") {
        None => None,
        Some(value) => {
            let path = fields.member_path("infobar");
            Some(boxed(
                b,
                value,
                &path,
                Site::Slot(Controller::Neo),
                Controller::Neo,
                source,
            )?)
        }
    };
    let appearance = match fields.take("appearance") {
        None => Appearance::default(),
        Some(value) => appearance(Fields::new(value, fields.member_path("appearance"))?)?,
    };
    Ok(Page {
        invalid: None,
        id,
        name,
        keys,
        dials,
        infobar,
        appearance,
        extra: fields.rest(),
    })
}

/// A required slot array: `null` is an empty slot. At most
/// [`super::MAX_SLOTS`], checked before any slot is read; a control is
/// boxed so an empty slot costs a pointer.
fn slots(
    b: &mut Budget,
    fields: &mut Fields,
    key: &str,
    controller: Controller,
    mut source: Option<&mut Source<'_>>,
) -> Result<Vec<Option<Box<Control>>>, LoadError> {
    let path = fields.member_path(key);
    let Value::Array(items) = fields.take_required(key)? else {
        return Err(fields.invalid(key));
    };
    bounded::<Option<Box<Control>>>(b, &items, super::MAX_SLOTS, &path)?;
    fields::map_exact(items, |at, value| match value {
        Value::Null => Ok(None),
        value => boxed(
            b,
            value,
            &fields::index(&path, at),
            Site::Slot(controller),
            controller,
            source.as_deref_mut(),
        )
        .map(Some),
    })
}

/// A control in its own allocation, charged.
fn boxed(
    b: &mut Budget,
    value: Value,
    path: &str,
    site: Site,
    controller: Controller,
    source: Option<&mut Source<'_>>,
) -> Result<Box<Control>, LoadError> {
    charge(b, size_of::<Control>())?;
    control_record(b, value, path, site, controller, source).map(Box::new)
}

fn control_record(
    b: &mut Budget,
    value: Value,
    path: &str,
    place: Site,
    controller: Controller,
    mut source: Option<&mut Source<'_>>,
) -> Result<Control, LoadError> {
    let result = Fields::new(value, path.to_owned())
        .and_then(|fields| control(b, fields, place, source.as_deref_mut()))
        .and_then(|mut control| {
            if let Some(source) = source.as_deref_mut() {
                check_control_fields(&control, place, path)?;
                if let Some(id) = source.transported_control_id(path) {
                    control.id = id;
                }
            }
            Ok(control)
        });
    match (result, source) {
        (Err(error), Some(source)) if error.path().is_some() => {
            let retained = projected_control(source, path, error, controller)?;
            charge(
                b,
                retained
                    .invalid
                    .as_ref()
                    .map_or(0, |value| value.raw().get().len()),
            )?;
            Ok(retained)
        }
        (result, _) => result,
    }
}

fn appearance(mut fields: Fields) -> Result<Appearance, LoadError> {
    let keys = optional_background(&mut fields, "keys")?;
    let touch_strip = optional_background(&mut fields, "touch_strip")?;
    Ok(Appearance {
        keys,
        touch_strip,
        extra: fields.rest(),
    })
}

fn optional_background(fields: &mut Fields, key: &str) -> Result<Option<Background>, LoadError> {
    match fields.take_optional(key) {
        None => Ok(None),
        Some(value) => background(Fields::new(value, fields.member_path(key))?).map(Some),
    }
}

fn background(mut fields: Fields) -> Result<Background, LoadError> {
    let source_id = fields.optional("source_id")?;
    let asset = fields.optional("asset")?;
    if source_id.is_some() && asset.is_some() {
        return Err(fields.invalid("asset"));
    }
    let background = fields.or::<ColorOrTheme>("background", ColorOrTheme::Hex(black()))?;
    if background == ColorOrTheme::Theme {
        return Err(fields.invalid("background"));
    }
    Ok(Background {
        source_id,
        asset,
        fit: fields.or("fit", Fit::Fill)?,
        background,
        extra: fields.rest(),
    })
}

fn unplaced(
    b: &mut Budget,
    mut fields: Fields,
    source: Option<&mut Source<'_>>,
) -> Result<Unplaced, LoadError> {
    let page_id = fields.required("page_id")?;
    let kind: super::SlotKind = fields.required("kind")?;
    let index = fields.required("index")?;
    let reason = fields.required("reason")?;
    let control_value = fields.take_required("control")?;
    let control = control_record(
        b,
        control_value,
        &fields.member_path("control"),
        Site::Unplaced,
        kind.controller(),
        source,
    )?;
    Ok(Unplaced {
        page_id,
        kind,
        index,
        reason,
        control,
        extra: fields.rest(),
    })
}

fn control(
    b: &mut Budget,
    mut fields: Fields,
    place: Site,
    mut source: Option<&mut Source<'_>>,
) -> Result<Control, LoadError> {
    charge(b, super::VALIDATE_PER_CONTROL)?;
    let id = fields.required("id")?;
    let action_value = fields.take_required("action")?;
    let action = action(Fields::new(action_value, fields.member_path("action"))?)?;
    let controller = fields.required("controller")?;
    let settings = fields.or("settings", Map::new())?;
    let mut resources = fields.or("resources", Map::new())?;
    super::normalise_control_resources(&mut resources);
    let states = match fields.take("states") {
        None => {
            charge(b, size_of::<State>())?;
            vec![State::default()]
        }
        Some(Value::Array(items)) => {
            let path = fields.member_path("states");
            bounded::<State>(b, &items, super::MAX_STATES, &path)?;
            fields::map_exact(items, |at, value| state(element(value, &path, at)?))?
        }
        Some(_) => return Err(fields.invalid("states")),
    };
    let initial_state = fields.or("initial_state", StateIndex::ZERO)?;
    let children_path = fields.member_path("children");
    let children = fields.array_or_empty("children")?;
    bounded::<Control>(b, &children, super::MAX_CHILDREN, &children_path)?;
    let children = fields::map_exact(children, |at, value| {
        control_record(
            b,
            value,
            &fields::index(&children_path, at),
            Site::Child,
            Controller::Keypad,
            source.as_deref_mut(),
        )
    })?;
    let gestures = match fields.take("gestures") {
        None => Gestures::default(),
        Some(value) => gestures(
            b,
            Fields::new(value, fields.member_path("gestures"))?,
            source.as_deref_mut(),
        )?,
    };
    let dial_bank = match fields.take_optional("dial_bank") {
        None => None,
        Some(value) => Some(dial_bank(
            b,
            Fields::new(value, fields.member_path("dial_bank"))?,
            source,
        )?),
    };
    let container = match fields.take_optional("container") {
        None => None,
        // Present, even `{}` or all-null, on anything but a container
        // child: that is a `bounds` failure.
        Some(_) if place != Site::Child => return Err(fields.invalid("container")),
        Some(value) => container(Fields::new(value, fields.member_path("container"))?)?,
    };
    Ok(Control {
        id,
        action,
        controller,
        settings,
        resources,
        states,
        initial_state,
        children,
        gestures,
        dial_bank,
        container,
        invalid: None,
        extra: fields.rest(),
    })
}

fn action(mut fields: Fields) -> Result<ActionRef, LoadError> {
    Ok(ActionRef {
        plugin: fields.required("plugin")?,
        uuid: fields.required("uuid")?,
        extra: fields.rest(),
    })
}

fn state(mut fields: Fields) -> Result<State, LoadError> {
    let defaults = State::default();
    let _: bool = fields.or("underline", false)?;
    Ok(State {
        title: fields.or("title", defaults.title)?,
        text: fields.or("text", defaults.text)?,
        show_title: fields.or("show_title", defaults.show_title)?,
        show_image: fields.or("show_image", defaults.show_image)?,
        show_readout: fields.or("show_readout", defaults.show_readout)?,
        colour: fields.or("colour", defaults.colour)?,
        background_colour: fields.or("background_colour", defaults.background_colour)?,
        font_family: fields.or("font_family", defaults.font_family)?,
        font_size: fields.or("font_size", defaults.font_size)?,
        bold: fields.or("bold", defaults.bold)?,
        italic: fields.or("italic", defaults.italic)?,
        inherit_background: fields.or("inherit_background", defaults.inherit_background)?,
        alignment: fields.or("alignment", defaults.alignment)?,
        image: fields.or("image", defaults.image)?,
        image_scale: fields.or("image_scale", defaults.image_scale)?,
        image_offset_x: fields.or("image_offset_x", defaults.image_offset_x)?,
        image_offset_y: fields.or("image_offset_y", defaults.image_offset_y)?,
        extra: fields.rest(),
    })
}

fn gestures(
    b: &mut Budget,
    mut fields: Fields,
    mut source: Option<&mut Source<'_>>,
) -> Result<Gestures, LoadError> {
    let double_press = optional_gesture(b, &mut fields, "double_press", source.as_deref_mut())?;
    let hold = optional_gesture(b, &mut fields, "hold", source)?;
    Ok(Gestures {
        double_press,
        hold,
        extra: fields.rest(),
    })
}

fn optional_gesture(
    b: &mut Budget,
    fields: &mut Fields,
    key: &str,
    source: Option<&mut Source<'_>>,
) -> Result<Option<Gesture>, LoadError> {
    match fields.take_optional(key) {
        None => Ok(None),
        Some(value) => gesture(b, Fields::new(value, fields.member_path(key))?, source).map(Some),
    }
}

fn gesture(
    b: &mut Budget,
    mut fields: Fields,
    source: Option<&mut Source<'_>>,
) -> Result<Gesture, LoadError> {
    let kind = match fields.take_required("kind")? {
        Value::String(kind) if kind == "choice" => {
            if fields.take("control").is_some() {
                return Err(fields.invalid("control"));
            }
            GestureKind::Choice {
                choice: fields.required("choice")?,
                settings: fields.or("settings", Map::new())?,
            }
        }
        Value::String(kind) if kind == "action" => {
            if fields.take("choice").is_some() {
                return Err(fields.invalid("choice"));
            }
            if fields.take("settings").is_some() {
                return Err(fields.invalid("settings"));
            }
            let value = fields.take_required("control")?;
            GestureKind::Action {
                control: boxed(
                    b,
                    value,
                    &fields.member_path("control"),
                    Site::Gesture,
                    Controller::Keypad,
                    source,
                )?,
            }
        }
        _ => return Err(fields.invalid("kind")),
    };
    Ok(Gesture {
        kind,
        extra: fields.rest(),
    })
}

fn dial_bank(
    b: &mut Budget,
    mut fields: Fields,
    mut source: Option<&mut Source<'_>>,
) -> Result<DialBank, LoadError> {
    let path = fields.member_path("members");
    let Value::Array(members) = fields.take_required("members")? else {
        return Err(fields.invalid("members"));
    };
    bounded::<Control>(b, &members, super::MAX_BANK_MEMBERS, &path)?;
    let members = fields::map_exact(members, |at, value| {
        control_record(
            b,
            value,
            &fields::index(&path, at),
            Site::BankMember,
            Controller::Encoder,
            source.as_deref_mut(),
        )
    })?;
    Ok(DialBank {
        members,
        selected: fields.or("selected", StateIndex::ZERO)?,
        extra: fields.rest(),
    })
}

/// `container`: typed members, unknown members kept; a
/// member that is `null` is absent, and a container with nothing left is
/// not stored. A malformed one is `bounds`.
fn container(mut fields: Fields) -> Result<Option<ContainerData>, LoadError> {
    let delays = match fields.take_optional("delays") {
        None => None,
        Some(value) => {
            let mut delays = Fields::new(value, fields.member_path("delays"))?;
            let press_release_ms = delay(&mut delays, "press_release_ms")?;
            let after_ms = delay(&mut delays, "after_ms")?;
            Some(Delays {
                press_release_ms,
                after_ms,
                extra: delays.rest(),
            })
        }
    };
    let list = match fields.take_optional("list") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|list| u8::try_from(list).ok())
                .and_then(|list| SwitchList::try_from(list).ok())
                .ok_or_else(|| fields.invalid("list"))?,
        ),
    };
    let slot = match fields.take_optional("slot") {
        None => None,
        Some(Value::String(text)) => Some(slot(&text).ok_or_else(|| fields.invalid("slot"))?),
        Some(_) => return Err(fields.invalid("slot")),
    };
    let state = match fields.take_optional("state") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|state| u8::try_from(state).ok())
                .and_then(|state| crate::containers::SetState::try_from(state).ok())
                .ok_or_else(|| fields.invalid("state"))?,
        ),
    };
    Ok(ContainerData {
        delays,
        list,
        slot,
        state,
        extra: fields.rest(),
    }
    .into_stored())
}

fn delay(fields: &mut Fields, key: &str) -> Result<DelayMs, LoadError> {
    let value: Int<0, 1000> = fields.required(key)?;
    u16::try_from(value.get())
        .ok()
        .and_then(DelayMs::new)
        .ok_or_else(|| fields.invalid(key))
}

/// The stored `slot` spellings (C-D8: snake case).
pub(super) fn slot(text: &str) -> Option<ChildSlot> {
    match text {
        "single" => Some(ChildSlot::Single),
        "double" => Some(ChildSlot::Double),
        "hold" => Some(ChildSlot::Hold),
        "rotate_ccw" => Some(ChildSlot::RotateCcw),
        "press" => Some(ChildSlot::Press),
        "rotate_cw" => Some(ChildSlot::RotateCw),
        _ => None,
    }
}

/// The stored spelling of a slot.
pub(super) const fn slot_name(slot: ChildSlot) -> &'static str {
    match slot {
        ChildSlot::Single => "single",
        ChildSlot::Double => "double",
        ChildSlot::Hold => "hold",
        ChildSlot::RotateCcw => "rotate_ccw",
        ChildSlot::Press => "press",
        ChildSlot::RotateCw => "rotate_cw",
    }
}
