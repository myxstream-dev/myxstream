//! The running virtual deck request socket and its bounded protocol.

use super::{
    Duration, Generic, Instant, Interest, LoopHandle, Mode, PathBuf, PostAction, SHOW_HERE_REQUEST,
    SHOWN_HERE_REPLY, State, UNCHANGED_REPLY, UnixListener, UnixStream,
};
use std::io::Read as _;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;

/// How long the surface waits, in all, for a request's line, and again to
/// write its answer, on its request socket.
pub(super) const REQUEST_IO_TIMEOUT: Duration = Duration::from_millis(100);
/// The longest request read.
const MAX_REQUEST_BYTES: usize = 64;

/// The surface's request socket. The surface holds its instance
/// lock, so a file left at the path is a dead surface's and is replaced.
/// Dropping it removes the file.
#[derive(Debug)]
pub(super) struct RequestSocket {
    path: PathBuf,
}

impl Drop for RequestSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Binds the request socket, `0600`, and answers it on the event loop.
/// Without it a toggle hides as before, so a failure is logged and the
/// surface runs on.
pub(super) fn serve_requests(
    path: PathBuf,
    loop_handle: &LoopHandle<'static, State>,
) -> Option<RequestSocket> {
    let bound = (|| {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    })();
    let listener = match bound {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(target: "myxstream_gui::vdeck::wayland", %error, "virtual deck request socket unavailable");
            return None;
        }
    };
    let socket = RequestSocket { path };
    let source = Generic::new(listener, Interest::READ, Mode::Level);
    if let Err(error) = loop_handle.insert_source(source, |_, listener, state| {
        state.accept_requests(listener);
        Ok(PostAction::Continue)
    }) {
        tracing::warn!(target: "myxstream_gui::vdeck::wayland", %error, "virtual deck request socket could not start");
        return None;
    }
    Some(socket)
}

/// Reads one request line within one deadline of [`REQUEST_IO_TIMEOUT`]
/// for the whole line and at most [`MAX_REQUEST_BYTES`].
/// Each read waits only for the time left, so a client that
/// trickles bytes is cut off at the deadline.
fn read_request(mut stream: &UnixStream) -> std::io::Result<Vec<u8>> {
    stream.set_nonblocking(false)?;
    let deadline = Instant::now() + REQUEST_IO_TIMEOUT;
    let mut request = Vec::with_capacity(MAX_REQUEST_BYTES);
    let mut buffer = [0_u8; MAX_REQUEST_BYTES];
    while !request.ends_with(b"\n") {
        let left = deadline.saturating_duration_since(Instant::now());
        let room = MAX_REQUEST_BYTES.saturating_sub(request.len());
        if left.is_zero() || room == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the request line was not complete in time and size",
            ));
        }
        stream.set_read_timeout(Some(left))?;
        let count = stream.read(buffer.get_mut(..room).unwrap_or_default())?;
        if count == 0 {
            break;
        }
        request.extend_from_slice(buffer.get(..count).unwrap_or_default());
    }
    Ok(request)
}

/// Answers one request: `show-here` is `shown-here` when `show_here` shows
/// the deck, and anything else is `unchanged`. `show_here` runs only for a
/// complete `show-here` line.
pub(super) fn answer(
    mut stream: &UnixStream,
    show_here: impl FnOnce() -> bool,
) -> std::io::Result<()> {
    let request = read_request(stream)?;
    let reply = if request == SHOW_HERE_REQUEST && show_here() {
        SHOWN_HERE_REPLY
    } else {
        UNCHANGED_REPLY
    };
    stream.set_write_timeout(Some(REQUEST_IO_TIMEOUT))?;
    stream.write_all(reply)
}
