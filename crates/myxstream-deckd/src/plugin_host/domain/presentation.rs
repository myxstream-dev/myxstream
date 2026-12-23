//! SDK device geometry and stored assignment counts.

use super::{DeviceDescriptor, SlotKind, descriptors};

pub(crate) const fn sdk_device_type(
    descriptor: Option<&DeviceDescriptor>,
    virtual_device: bool,
) -> Option<u8> {
    if virtual_device {
        return Some(11);
    }
    let Some(descriptor) = descriptor else {
        return None;
    };
    match descriptor.id.as_bytes() {
        b"streamdeck-original" | b"streamdeck-mk2" => Some(0),
        b"streamdeck-mini" => Some(1),
        b"streamdeck-xl" => Some(2),
        b"streamdeck-pedal" => Some(5),
        b"streamdeck-plus" => Some(7),
        b"streamdeck-neo" => Some(9),
        b"streamdeck-studio" => Some(10),
        b"streamdeck-plus-xl" => Some(13),
        _ => None,
    }
}

pub(super) fn supports_sdk_device_type(device_type: u8) -> bool {
    descriptors()
        .iter()
        .any(|descriptor| sdk_device_type(Some(descriptor), false) == Some(device_type))
}

/// The descriptor-sized SDK image surface for one controller slot.
#[must_use]
pub(crate) const fn plugin_image_size(
    descriptor: Option<&DeviceDescriptor>,
    virtual_key_size: Option<(u32, u32)>,
    virtual_device: bool,
    kind: SlotKind,
) -> Option<(u32, u32)> {
    if virtual_device {
        return match kind {
            SlotKind::Key => virtual_key_size,
            SlotKind::Dial | SlotKind::Infobar => None,
        };
    }
    let Some(descriptor) = descriptor else {
        return None;
    };
    match kind {
        SlotKind::Key if descriptor.is_visual => {
            Some((descriptor.key_size[0] as u32, descriptor.key_size[1] as u32))
        }
        SlotKind::Dial if descriptor.dials != 0 => match descriptor.touchscreen_size {
            Some([width, height]) => {
                Some(((width / descriptor.dials as u16) as u32, height as u32))
            }
            None => None,
        },
        SlotKind::Infobar => match descriptor.window_size {
            Some([width, height]) => Some((width as u32, height as u32)),
            None => None,
        },
        SlotKind::Key | SlotKind::Dial => None,
    }
}
