//! The SDK connect call for the installed page.

use myxstream_ipc::codec::{EncodeError, encode_compact};
use myxstream_ipc::dto::plugin::inspector::Registration;
use myxstream_ipc::types::JsonObject;

const REGISTER_EVENT: &str = "registerPropertyInspector";

/// A JavaScript string literal for `text` (a JSON string is a valid
/// ECMAScript 2019 string literal).
///
/// # Errors
///
/// Never in practice: a `&str` always encodes.
pub fn script_string_literal(text: &str) -> Result<String, EncodeError> {
    encode_compact(text)
}

/// The one-shot SDK registration call:
/// `connectOpenActionSocket` if defined, else
/// `connectElgatoStreamDeckSocket`, retried every 50 ms up to 100 times,
/// with the loopback port, per-open registration value, the
/// registration event, and `inInfo` and `inActionInfo` as JSON strings.
///
/// # Errors
///
/// When `info` or `action_info` cannot be encoded (they are admitted wire
/// values, so never in practice).
pub fn register_call(
    registration: &Registration,
    info: &JsonObject,
    action_info: &JsonObject,
) -> Result<String, EncodeError> {
    let arguments = [
        script_string_literal(&registration.port.get().to_string())?,
        script_string_literal(registration.value.as_str())?,
        script_string_literal(REGISTER_EVENT)?,
        script_string_literal(&encode_compact(info)?)?,
        script_string_literal(&encode_compact(action_info)?)?,
    ]
    .join(", ");
    Ok(format!(
        r#"(function () {{
  if (window.__myxstreamInspectorRegistered) return;
  var attempts = 0;
  function register() {{
    if (window.__myxstreamInspectorRegistered) return;
    var initializer =
      (typeof window.connectOpenActionSocket === "function")
        ? window.connectOpenActionSocket
        : ((typeof window.connectElgatoStreamDeckSocket === "function")
          ? window.connectElgatoStreamDeckSocket : null);
    if (initializer === null) {{
      if (attempts++ < 100) window.setTimeout(register, 50);
      return;
    }}
    window.__myxstreamInspectorRegistered = true;
    initializer({arguments});
  }}
  register();
}})();"#
    ))
}

/// Observe only the page's SDK endpoint so retarget can use the standard
/// WebSocket closing handshake. The browser transmits queued messages
/// before Close. Other `WebSockets` and the SDK hook keep their normal API.
pub fn drain_hook(port: u16) -> String {
    format!(
        r#"(() => {{
  const NativeSocket = window.WebSocket;
  const sockets = new Set();
  const close = NativeSocket.prototype.close;
  const listen = EventTarget.prototype.addEventListener;
  let draining = false;
  window.WebSocket = new Proxy(NativeSocket, {{
    construct(target, args, newTarget) {{
      const socket = Reflect.construct(target, args, newTarget);
      const url = new URL(socket.url);
      if (url.protocol === "ws:" && (url.port || "80") === "{port}"
          && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {{
        if (draining) {{
          close.call(socket);
        }} else {{
          sockets.add(socket);
          listen.call(socket, "close", () => sockets.delete(socket), {{ once: true }});
        }}
      }}
      return socket;
    }}
  }});
  window.__myxstreamDrainInspector = async () => {{
    draining = true;
    const drained = await Promise.all(Array.from(sockets, socket => new Promise(resolve => {{
      if (socket.readyState === NativeSocket.CLOSED) {{
        resolve(true);
        return;
      }}
      const connected = socket.readyState !== NativeSocket.CONNECTING;
      listen.call(socket, "close", event => resolve(!connected || event.wasClean), {{ once: true }});
      close.call(socket);
    }})));
    return drained.every(Boolean);
  }};
}})();"#
    )
}
#[cfg(test)]
mod tests;
