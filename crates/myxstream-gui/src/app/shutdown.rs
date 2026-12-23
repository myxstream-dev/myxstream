//! SIGTERM and SIGINT.
//!
//! The handlers only queue a message on the event loop: `myxstream gui
//! stop` (systemd's SIGTERM) then runs the same orderly quit as a window
//! close, from the top of `update`, never from inside signal delivery. The
//! first signal starts the shutdown; later ones are ignored by the app.
//! The signal streams are tokio's, on iced's own runtime.

use iced::Subscription;
use iced::futures::{SinkExt as _, Stream};
use tokio::signal::unix::{SignalKind, signal};

/// Which signal arrived.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum QuitSignal {
    Terminate,
    Interrupt,
}

/// The two signals as a subscription.
pub fn signals() -> Subscription<QuitSignal> {
    Subscription::run(stream)
}

fn stream() -> impl Stream<Item = QuitSignal> {
    iced::stream::channel(1, async |mut output| {
        let (mut terminate, mut interrupt) = match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) {
            (Ok(terminate), Ok(interrupt)) => (terminate, interrupt),
            (Err(error), _) | (_, Err(error)) => {
                tracing::warn!(%error, "signal handlers could not be installed");
                return;
            }
        };
        loop {
            let received = tokio::select! {
                Some(()) = terminate.recv() => QuitSignal::Terminate,
                Some(()) = interrupt.recv() => QuitSignal::Interrupt,
                else => return,
            };
            if output.send(received).await.is_err() {
                return;
            }
        }
    })
}
