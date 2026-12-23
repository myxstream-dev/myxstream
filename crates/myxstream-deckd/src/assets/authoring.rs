//! Check explicit artwork references before admitting an authoring write.

use myxstream_core::values::Asset;
use myxstream_ipc::{
    codec::JsonPointer,
    dto::deck::{
        authoring::EditOp,
        device::ScreensaverPatch,
        layout::{
            DialBankSpec, GestureSpec, GesturesSpec, NestedControlSpec, StateImage, StateInput,
        },
    },
    types::{BoundedVec, Patch},
};

use super::Library;
use crate::error::DeckError;

#[derive(Clone)]
pub(crate) struct ArtworkAdmission(pub(crate) Option<Library>);

struct ControlImages<'a> {
    states: &'a Option<BoundedVec<StateInput, 1, 16>>,
    children: &'a Option<BoundedVec<NestedControlSpec, 0, 64>>,
    gestures: &'a Option<GesturesSpec>,
    dial_bank: &'a Patch<DialBankSpec>,
}

impl ArtworkAdmission {
    pub(crate) fn admit_edit_images(&self, op: &EditOp) -> Result<(), DeckError> {
        let root = JsonPointer::root().key("op");
        match op {
            EditOp::PageCreate(page) => self.admit_image(
                page.touch_strip
                    .as_ref()
                    .and_then(|background| background.parts().asset.as_ref())
                    .map(Asset::as_str),
                root.key("touchStrip").key("asset"),
            ),
            EditOp::PageSetAppearance(page) => self.admit_image(
                page.parts()
                    .appearance
                    .parts()
                    .asset
                    .as_ref()
                    .map(Asset::as_str),
                root.key("appearance").key("asset"),
            ),
            EditOp::ControlSet(write) => {
                let row = write.control.get();
                self.admit_control_images(
                    &ControlImages {
                        states: &row.states,
                        children: &row.children,
                        gestures: &row.gestures,
                        dial_bank: &row.dial_bank,
                    },
                    &root.key("control"),
                )?;
                Ok(())
            }
            EditOp::ControlSetMany(bulk) => {
                for (index, write) in bulk.writes.parts().as_slice().iter().enumerate() {
                    if let Some(input) = &write.control {
                        let row = input.get();
                        self.admit_control_images(
                            &ControlImages {
                                states: &row.states,
                                children: &row.children,
                                gestures: &row.gestures,
                                dial_bank: &row.dial_bank,
                            },
                            &JsonPointer::root()
                                .key("op")
                                .key("writes")
                                .index(index)
                                .key("control"),
                        )?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn admit_screensaver_images(
        &self,
        patch: &Patch<ScreensaverPatch>,
    ) -> Result<(), DeckError> {
        if let Patch::Set(patch) = patch {
            for (field, value) in [("asset", &patch.asset), ("touchAsset", &patch.touch_asset)] {
                if let Patch::Set(asset) = value {
                    self.admit_image(
                        Some(asset.as_str()),
                        JsonPointer::root().key("screensaver").key(field),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn admit_control_images(
        &self,
        images: &ControlImages<'_>,
        root: &JsonPointer,
    ) -> Result<(), DeckError> {
        if let Some(states) = images.states {
            for (index, state) in states.as_slice().iter().enumerate() {
                self.admit_image(
                    state.image.as_ref().map(StateImage::as_str),
                    root.clone().key("states").index(index).key("image"), // clone: retain the control path for sibling fields.
                )?;
            }
        }
        if let Some(children) = images.children {
            for (index, child) in children.as_slice().iter().enumerate() {
                self.admit_nested_images(child, &root.clone().key("children").index(index))?; // clone: retain the control path for sibling fields.
            }
        }
        if let Some(gestures) = images.gestures {
            for (name, gesture) in [
                ("hold", &gestures.hold),
                ("doublePress", &gestures.double_press),
            ] {
                if let Some(GestureSpec::Action(action)) = gesture {
                    self.admit_nested_images(
                        &action.control,
                        &root.clone().key("gestures").key(name).key("control"), // clone: retain the path for the other gesture.
                    )?; // clone: retain the control path for sibling fields.
                }
            }
        }
        if let Patch::Set(bank) = images.dial_bank {
            for (index, member) in bank.parts().members.as_slice().iter().enumerate() {
                self.admit_nested_images(
                    member,
                    &root.clone().key("dialBank").key("members").index(index), // clone: retain the bank path for siblings.
                )?; // clone: retain the control path for sibling fields.
            }
        }
        Ok(())
    }

    fn admit_nested_images(
        &self,
        row: &NestedControlSpec,
        root: &JsonPointer,
    ) -> Result<(), DeckError> {
        self.admit_control_images(
            &ControlImages {
                states: &row.states,
                children: &row.children,
                gestures: &row.gestures,
                dial_bank: &row.dial_bank,
            },
            root,
        )
    }

    fn admit_image(&self, reference: Option<&str>, path: JsonPointer) -> Result<(), DeckError> {
        let missing = reference.is_some_and(|image| {
            if image.starts_with("asset:") {
                !self
                    .0
                    .as_ref()
                    .is_some_and(|library| library.holds_asset(image))
            } else {
                image.starts_with("glyph:") && !crate::render_scheduler::holds_glyph(image)
            }
        });
        if missing {
            return Err(DeckError::MissingImage(path));
        }
        Ok(())
    }
}
