//! The `mixer.toml` codec.

use myxstream_core::toml_doc::{LoadReason, TomlDocument, TomlLoadError};

use super::CodecWriteError;
use super::check::check_model;
use super::decode::{decode_lists, route_volume_repairs, take_system_pins, with_system_pins};
use super::fields::MIXER_ROOT_KEYS;
use super::unknown;
use super::write::{write_lists, write_route_volume_repairs};
use crate::model::MixerModel;

/// The `mixer.toml` byte cap.
pub const MIXER_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The `mixer.toml` item budget:
/// with the profiles budget it keeps both documents' worst-case load under
/// 1 GiB. A maximal real file (16 channels × 4096 pins) is about 69,000.
pub const MIXER_MAX_ITEMS: usize = 112_000;

/// `mixer.toml` as loaded (or a first run), with its model.
///
/// The model is the persisted state: attached outputs ([`crate::model::Mix::outputs`])
/// are runtime observations, empty after a load and ignored by writes.
#[derive(Clone, Debug)]
pub struct MixerDocument {
    /// `None` until a missing file is first written.
    doc: Option<TomlDocument>,
    model: MixerModel,
    /// The pins the stored `system` row carried, dropped by the load.
    discarded_system_pins: Vec<String>,
    poisoned: bool,
}

impl MixerDocument {
    /// Decodes and validates `mixer.toml`. An absent `channels` member is
    /// the System channel only, with a fixed swatch, so the same bytes
    /// always decode to the same model.
    ///
    /// # Errors
    ///
    /// [`TomlLoadError`] with the load reason (`size`, `syntax`,
    /// `version`, `bounds`, `identity`, `reference`) and the path of the
    /// first failing member. The caller leaves persistence unarmed and never
    /// overwrites the file.
    pub fn parse(bytes: &[u8]) -> Result<Self, TomlLoadError> {
        let mut doc = TomlDocument::parse_with_items(bytes, MIXER_MAX_BYTES, MIXER_MAX_ITEMS)?;
        let mut model = decode_lists(&doc.root(), true)?;
        let repairs = route_volume_repairs(&doc.root(), &model)?;
        if !repairs.is_empty() {
            doc.edit(|root| write_route_volume_repairs(root, &model, &repairs))
                .map_err(|_| TomlLoadError::at_path(LoadReason::Bounds, "routes"))?;
        }
        // The System channel holds no pins. The document loses them
        // too, so the next write leaves them out.
        let discarded_system_pins = take_system_pins(&mut model);
        if !discarded_system_pins.is_empty() {
            let stored = with_system_pins(&model, &discarded_system_pins);
            doc.edit(|root| write_lists(root, Some(&stored), &model))
                .map_err(|_| TomlLoadError::at_path(LoadReason::Bounds, "channels"))?;
        }
        // The codec's rules include the model's invariants; this is a
        // defensive cross-check, never expected to fail.
        model
            .validate()
            .map_err(|_| TomlLoadError::at_path(LoadReason::Bounds, ""))?;
        Ok(Self {
            doc: Some(doc),
            model,
            discarded_system_pins,
            poisoned: false,
        })
    }

    /// The valid first-run state of a missing `mixer.toml`: the
    /// System channel only, its swatch the least used one with ties broken
    /// by the caller's injected `colour_tie` (Tier 0 draws no randomness).
    /// Nothing is on disk until it is written; the caller writes
    /// [`Self::to_bytes`] when it arms the store, so the chosen swatch
    /// persists.
    #[must_use]
    pub fn first_run(colour_tie: usize) -> Self {
        Self {
            doc: None,
            model: MixerModel::first_run(colour_tie),
            discarded_system_pins: Vec::new(),
            poisoned: false,
        }
    }

    /// The decoded (persisted) model.
    #[must_use]
    pub fn model(&self) -> &MixerModel {
        &self.model
    }

    /// The pins the stored `system` row carried, which the load dropped
    /// (the System channel holds no pins), in stored order.
    #[must_use]
    pub fn discarded_system_pins(&self) -> &[String] {
        &self.discarded_system_pins
    }

    /// The model, consuming the document.
    #[must_use]
    pub fn into_model(self) -> MixerModel {
        self.model
    }

    /// The unknown members the document retains: at its root and inside its
    /// known records. They survive every write of a record that
    /// stays.
    #[must_use]
    pub fn unknown_members(&self) -> usize {
        self.doc.as_ref().map_or(0, |doc| {
            let root = doc.root();
            root.unknown_count(MIXER_ROOT_KEYS) + unknown::in_lists(&root)
        })
    }

    /// Writes `model` into the document: only what differs from the loaded
    /// state changes; kept records keep their comments and unknown members.
    /// Returns whether anything changed (a no-op writes nothing).
    ///
    /// The model is taken by value and kept, so the codec copies neither
    /// the model nor the document (attached outputs are cleared in place).
    /// The edit allocates only the members it writes; [`Self::to_bytes`]
    /// then allocates the output, at most the 4 MiB cap.
    ///
    /// # Errors
    ///
    /// [`CodecWriteError::Invalid`] if `model` breaks a rule the load
    /// enforces (checked before anything is edited, so the document is
    /// unchanged); [`CodecWriteError::Poisoned`] after an earlier write
    /// failed part-way.
    pub fn update(&mut self, model: MixerModel) -> Result<bool, CodecWriteError> {
        if self.poisoned {
            return Err(CodecWriteError::Poisoned);
        }
        let new = persisted(model);
        if new == self.model {
            return Ok(false);
        }
        check_model(&new, "").map_err(CodecWriteError::Invalid)?;
        let result = if let Some(doc) = &mut self.doc {
            doc.edit(|root| write_lists(root, Some(&self.model), &new))
        } else {
            let mut doc = TomlDocument::new_with_items(MIXER_MAX_BYTES, MIXER_MAX_ITEMS);
            let result = doc.edit(|root| write_lists(root, None, &new));
            self.doc = Some(doc);
            result
        };
        if let Err(error) = result {
            self.poisoned = true;
            return Err(error.into());
        }
        self.model = new;
        Ok(true)
    }

    /// Serialises the document. A first-run document that was never
    /// updated becomes the canonical file of its model.
    ///
    /// # Errors
    ///
    /// [`CodecWriteError::Toml`] when the file would break a limit (over
    /// the cap, too deep); [`CodecWriteError::Poisoned`] after a failed
    /// write. The caller writes nothing.
    pub fn to_bytes(&self) -> Result<Vec<u8>, CodecWriteError> {
        if self.poisoned {
            return Err(CodecWriteError::Poisoned);
        }
        if let Some(doc) = &self.doc {
            return Ok(doc.to_bytes()?);
        }
        let mut doc = TomlDocument::new_with_items(MIXER_MAX_BYTES, MIXER_MAX_ITEMS);
        doc.edit(|root| write_lists(root, None, &self.model))?;
        Ok(doc.to_bytes()?)
    }
}

/// The persisted view of a model: attached outputs cleared.
pub(super) fn persisted(mut model: MixerModel) -> MixerModel {
    for mix in &mut model.mixes {
        mix.outputs.clear();
    }
    model
}
