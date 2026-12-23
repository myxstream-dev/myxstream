//! Device addressing: a `serial` argument becomes
//! `deviceId = stable_id(["device", serial])` locally, except a virtual
//! deck's serial, a lower-case hyphenated UUID that is also its id;
//! no request carries a serial.

use myxstream_core::ids::stable_id;
use myxstream_ipc::client::sanitise_for_display;
use myxstream_ipc::dto::deck::{common::DeviceId, errors};
use myxstream_ipc::error::Kind;

use crate::errors::CliError;

/// The `deviceId` of the device with `serial`.
///
/// # Errors
///
/// Only on a defect (the derived id always satisfies `Id`).
pub(crate) fn device_id(serial: &str) -> Result<DeviceId, CliError> {
    let id = if is_virtual_serial(serial) {
        serial.to_owned()
    } else {
        stable_id(["device", serial])
            .map_err(|error| CliError::Internal(format!("device id: {error}")))?
            .hyphenated()
            .to_string()
    };
    DeviceId::parse(id).map_err(|error| CliError::Internal(format!("device id: {error}")))
}

/// Use the same refusal for a missing snapshot row and a deckd find by id.
pub(crate) fn unknown_serial(serial: &str, id: &DeviceId) -> CliError {
    CliError::UnknownSerial {
        message: serial_message(serial),
        wire: errors::unknown_deck(id),
    }
}

fn serial_message(serial: &str) -> String {
    format!("unknown deck serial: {}", sanitise_for_display(serial))
}

/// An explicit virtual device id was absent from the snapshot.
pub(crate) fn unknown_virtual_deck(id: &str) -> CliError {
    let shown = sanitise_for_display(id);
    CliError::not_found("device", id, format!("unknown virtual deck: {shown}"))
}

/// Relabel only a refusal for the device addressed by the serial argument.
pub(crate) fn name_serial(error: CliError, serial: Option<&str>) -> CliError {
    match (error, serial) {
        (CliError::Daemon(wire), Some(serial))
            if wire.kind() == Kind::NotFound
                && wire.data().text("entity") == Some("device")
                && device_id(serial)
                    .is_ok_and(|id| wire.data().text("id") == Some(id.as_str())) =>
        {
            CliError::UnknownSerial {
                message: serial_message(serial),
                wire,
            }
        }
        (CliError::WithData { error, data }, Some(serial)) => {
            name_serial(*error, Some(serial)).with_data(data)
        }
        (error, _) => error,
    }
}

/// Whether `serial` has a virtual deck's form, a lower-case hyphenated UUID
/// No Stream Deck reports such a serial.
fn is_virtual_serial(serial: &str) -> bool {
    serial.len() == 36
        && serial.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

#[cfg(test)]
mod tests;
