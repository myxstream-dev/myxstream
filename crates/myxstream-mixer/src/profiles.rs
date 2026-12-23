//! Pure mixer profile collection and restore semantics.

use std::collections::BTreeSet;

use crate::Error;
use crate::codec::{SNAPSHOT_MAX_JSON_BYTES, snapshot_json_size};
use crate::model::{MixerModel, is_safe_id};

/// Maximum saved profiles.
pub const MAX_PROFILES: usize = 64;
/// Maximum profile display-name length.
pub const MAX_PROFILE_NAME: usize = 80;

/// One saved mixer profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub saved_at: String,
    pub snapshot: MixerModel,
}

/// Ordered mixer profile state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profiles {
    pub active_profile_id: Option<String>,
    pub profiles: Vec<Profile>,
}

impl Profiles {
    /// Save or replace a profile using a caller-supplied timestamp.
    ///
    /// # Errors
    /// Returns an error for an invalid id, name, snapshot, or collection limit.
    pub fn save(
        &mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        snapshot: &MixerModel,
        timestamp: impl Into<String>,
    ) -> Result<&Profile, Error> {
        let id = id.into();
        validate_profile_id(&id)?;
        let name = name.into();
        validate_name(&name)?;
        validate_snapshot(snapshot)?;
        let timestamp = timestamp.into();
        if let Some(index) = self.profiles.iter().position(|item| item.id == id) {
            self.active_profile_id = Some(id);
            let profile = self.profiles.get_mut(index).ok_or_else(|| Error::Unknown {
                kind: "profile",
                id: String::new(),
            })?;
            profile.name = name;
            profile.saved_at = timestamp;
            profile.snapshot = profile_snapshot(snapshot);
            return Ok(profile);
        }
        if self.profiles.len() >= MAX_PROFILES {
            return Err(Error::Limit {
                kind: "mixer profile",
                limit: MAX_PROFILES,
            });
        }
        self.profiles.push(Profile {
            id: String::from(id.as_str()),
            name,
            created_at: String::from(timestamp.as_str()),
            saved_at: timestamp,
            snapshot: profile_snapshot(snapshot),
        });
        self.active_profile_id = Some(id);
        self.profiles.last().ok_or_else(|| Error::Unknown {
            kind: "profile",
            id: String::new(),
        })
    }

    /// Rename an existing profile.
    ///
    /// # Errors
    /// Returns an error for an invalid name or unknown profile id.
    pub fn rename(&mut self, id: &str, name: impl Into<String>) -> Result<(), Error> {
        let name = name.into();
        validate_name(&name)?;
        let profile = self
            .profiles
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| Error::Unknown {
                kind: "profile",
                id: id.to_owned(),
            })?;
        profile.name = name;
        Ok(())
    }

    /// Delete an inactive profile while retaining at least one profile.
    ///
    /// # Errors
    /// Returns an error for an unknown, active, or last remaining profile.
    pub fn delete(&mut self, id: &str) -> Result<Profile, Error> {
        if self.profiles.len() <= 1 {
            return Err(Error::Invalid {
                field: "profile",
                message: String::from("at least one profile must remain"),
            });
        }
        if self.active_profile_id.as_deref() == Some(id) {
            return Err(Error::Invalid {
                field: "profile",
                message: String::from("load another profile before deleting the active profile"),
            });
        }
        let index = self
            .profiles
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| Error::Unknown {
                kind: "profile",
                id: id.to_owned(),
            })?;
        Ok(self.profiles.remove(index))
    }

    /// Select an existing profile, or clear the active selection.
    ///
    /// # Errors
    /// Returns an error when the requested profile does not exist.
    pub fn set_active(&mut self, id: Option<&str>) -> Result<(), Error> {
        if let Some(id) = id {
            if !self.profiles.iter().any(|item| item.id == id) {
                return Err(Error::Unknown {
                    kind: "profile",
                    id: id.to_owned(),
                });
            }
            self.active_profile_id = Some(id.to_owned());
        } else {
            self.active_profile_id = None;
        }
        Ok(())
    }

    /// Return the default profile id when present, then the first profile id.
    #[must_use]
    pub fn fallback_id(&self) -> Option<&str> {
        if self.profiles.iter().any(|item| item.id == "default") {
            Some("default")
        } else {
            self.profiles.first().map(|item| item.id.as_str())
        }
    }

    /// Build a restorable snapshot. App settings are not part of a snapshot,
    /// so the current ones are kept by construction.
    ///
    /// A snapshot stores each mix's desired output, not an attached one.
    /// Restore attaches desired outputs by the reattach rule of
    /// [`MixerModel::reattach_outputs`] (display order; a device goes to
    /// the first mix that desires it). When `available_sinks` is empty
    /// ("cannot inspect") every desired output counts as
    /// available; the hot-plug pass then corrects it.
    ///
    /// `attachable` is required: only a desired output it admits is ever
    /// attached. A `PipeWire` sink is listed only if its `node.name` is a
    /// wire `NodeName`, so audiod passes `wire::observed::attachable`; a
    /// `Text(4096)` desired output that is not one stays detached.
    ///
    /// # Errors
    /// Returns an error when the profile does not exist.
    #[expect(
        clippy::implicit_clone,
        reason = "restore requires an independently owned model snapshot"
    )]
    pub fn snapshot_for_restore(
        &self,
        id: &str,
        available_sinks: &BTreeSet<String>,
        attachable: impl Fn(&str) -> bool,
    ) -> Result<MixerModel, Error> {
        let profile = self
            .profiles
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| Error::Unknown {
                kind: "profile",
                id: id.to_owned(),
            })?;
        let mut model = profile.snapshot.to_owned();
        for mix in &mut model.mixes {
            mix.outputs.clear();
        }
        model.reattach(|name| {
            attachable(name) && (available_sinks.is_empty() || available_sinks.contains(name))
        });
        Ok(model)
    }
}

/// The stored form of a live model: attached outputs are runtime
/// observations and are not part of a snapshot.
fn profile_snapshot(model: &MixerModel) -> MixerModel {
    let mut snapshot = model.to_owned();
    for mix in &mut snapshot.mixes {
        mix.outputs.clear();
    }
    snapshot
}

fn validate_snapshot(model: &MixerModel) -> Result<(), Error> {
    model.validate()?;
    if model.mixes.is_empty() {
        return Err(Error::Invalid {
            field: "profile snapshot",
            message: String::from("must contain at least one Output Channel"),
        });
    }
    // The known members alone already bound the logical size; a
    // write also counts the unknown members the stored profile keeps.
    if snapshot_json_size(model, None) > SNAPSHOT_MAX_JSON_BYTES {
        return Err(Error::Limit {
            kind: "profile snapshot bytes",
            limit: SNAPSHOT_MAX_JSON_BYTES,
        });
    }
    Ok(())
}

fn validate_profile_id(id: &str) -> Result<(), Error> {
    if !is_safe_id(id) || id.chars().count() > 64 {
        Err(Error::Invalid {
            field: "profile id",
            message: String::from("must be a safe id of at most 64 characters"),
        })
    } else {
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), Error> {
    if name.trim().is_empty() || name.chars().count() > MAX_PROFILE_NAME {
        Err(Error::Invalid {
            field: "profile name",
            message: format!("must be non-empty and at most {MAX_PROFILE_NAME} characters"),
        })
    } else {
        Ok(())
    }
}
