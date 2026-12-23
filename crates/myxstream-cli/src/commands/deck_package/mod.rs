//! Installed plugin and bundled-profile commands.

mod installed;
mod render;
mod wire;

use myxstream_ipc::client::Method;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::general;
use myxstream_ipc::dto::plugin::package;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::{Context, Done, not_built};
use crate::commands::wire::path_value;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::device::device_id;
use crate::local::paths::Access;
use crate::output::PlainValue;
use crate::output::Rendered;
use wire::{admit, object};

/// `deck package install`: consent needs interactive input and a visible prompt.
pub(super) const fn prompt_available(stdin_is_terminal: bool, stderr_is_terminal: bool) -> bool {
    stdin_is_terminal && stderr_is_terminal
}

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    let args = Args(context);
    match words {
        [
            "deck",
            "package",
            op @ ("inspect" | "install" | "list" | "remove-preview" | "remove" | "enable"
            | "disable" | "restart"),
        ] => installed::run(&args, op, link).await,
        ["deck", "package", "profiles", "list"] => profiles_list(&args, link).await,
        ["deck", "package", "profiles", "install"] => profiles_install(&args, link).await,
        _ => {
            link.close();
            Err(not_built(words))
        }
    }
}

/// The parsed arguments of the leaf.
struct Args<'a, 'c>(&'a Context<'c>);

impl Args<'_, '_> {
    /// A required positional or option: present whenever parsing succeeded.
    fn get(&self, dest: &str) -> Result<&str, CliError> {
        self.0
            .parsed
            .str(dest)
            .ok_or_else(|| CliError::Internal(format!("argument {dest} is missing")))
    }

    /// The required string `dest` as a JSON value.
    fn value(&self, dest: &str) -> Result<Value, CliError> {
        self.get(dest).map(Value::from)
    }

    /// A path argument resolved to an absolute `ClientPath` by
    /// the shared [`path_value`] (off the async thread). An argument or a
    /// resolved path that is not valid UTF-8 cannot be a `ClientPath`: it is
    /// refused locally with the shared `local/paths.rs` text, exit 1, and
    /// nothing is sent.
    async fn read_path(&self, dest: &str) -> Result<Value, CliError> {
        path_value(self.get(dest)?, Access::Read, self.0).await
    }
}

/// Admits `params` as `M`'s request, then calls `M` and closes the
/// link (before rendering). A refused value is never sent.
async fn admit_and_call<M>(link: Link, params: Map<String, Value>) -> Result<M::Result, CliError>
where
    M: Method,
    M::Params: DeserializeOwned,
{
    let params = admit::<M>(params);
    match params {
        Ok(params) => call_once::<M>(link, &params).await,
        Err(error) => {
            link.close();
            Err(error)
        }
    }
}

/// Calls `M` with `params`, then closes the link (before rendering).
async fn call_once<M: Method>(link: Link, params: &M::Params) -> Result<M::Result, CliError> {
    let result = link.call::<M>(params).await;
    link.close();
    result
}

/// The wire form of a decoded DTO, for the renderers.
fn py<T: Serialize + ?Sized>(dto: &T) -> Result<PlainValue, CliError> {
    PlainValue::from_daemon_dto(dto).map_err(CliError::Internal)
}

/// The member `name` of `result`'s wire form (a section the request
/// included; decoding guarantees the daemon sent it only when asked).
fn section<T: Serialize + ?Sized>(result: &T, name: &str) -> Result<PlainValue, CliError> {
    Ok(py(result)?.get(name).cloned().unwrap_or(PlainValue::Null)) // clone: the section outlives the whole value.
}

/// The rows of a list value; nothing for anything else.
fn items(value: &PlainValue) -> &[PlainValue] {
    match value {
        PlainValue::List(items) => items,
        _ => &[],
    }
}

/// A success whose `--json` is `json_object` and whose human form is
/// `human`.
fn done<T: Serialize + ?Sized>(json_object: &T, human: String) -> Result<Done, CliError> {
    Rendered::new(json_object, human)
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// `deck package profiles list`: `plugin.package.listProfiles
/// {installationId}`, then `deck.snapshot` only when some profile has
/// `installed` rows, to show each `deviceId` as its serial;
/// the bundled profiles text; `--json` prints the `listProfiles` result.
async fn profiles_list(args: &Args<'_, '_>, link: Link) -> Result<Done, CliError> {
    let params = object([("installationId", args.value("installation_id")?)]);
    let listed = match admit::<package::ListProfiles>(params) {
        Ok(params) => link.call::<package::ListProfiles>(&params).await,
        Err(error) => Err(error),
    };
    let result = match listed {
        Ok(result) => result,
        Err(error) => {
            link.close();
            return Err(error);
        }
    };
    let any_installed = result
        .listing
        .get()
        .profiles
        .as_slice()
        .iter()
        .any(|profile| !profile.installed.as_slice().is_empty());
    let devices = if any_installed {
        let snapshot = call_once::<general::Snapshot>(link, &NoParams {}).await?;
        section(&snapshot, "devices")?
    } else {
        link.close();
        PlainValue::List(Vec::new())
    };
    let listing = py(&result.listing)?;
    // A device missing from the inventory (removed meanwhile) shows its
    // `deviceId`.
    let serial = |row: &PlainValue| {
        let device = row.get("deviceId");
        items(&devices)
            .iter()
            .find(|candidate| candidate.get("deviceId") == device)
            .and_then(|candidate| candidate.get("serial"))
            .or(device)
            .map_or_else(String::new, PlainValue::display)
    };
    done(&result, render::bundled_profiles(&listing, serial))
}

/// `deck package profiles install`:
/// `plugin.package.installProfile {installationId, deviceId, profileName}`
/// (30 s), `deviceId` derived from `serial`; no
/// `expectedRevision`; the bundled install text.
async fn profiles_install(args: &Args<'_, '_>, link: Link) -> Result<Done, CliError> {
    let serial = args.get("serial")?;
    let device = device_id(serial)?;
    let params = object([
        ("installationId", args.value("installation_id")?),
        ("deviceId", Value::from(device.as_str())),
        ("profileName", args.value("profile_name")?),
    ]);
    let result = admit_and_call::<package::InstallProfile>(link, params).await?;
    let human = render::bundled_install(&py(&result)?, serial);
    done(&result, human)
}

#[cfg(test)]
pub(super) mod fixture_tests;
