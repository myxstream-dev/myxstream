//! Application subscriptions and frame interests.

use super::{
    App, AudioSlot, ControlSlot, LinkEvent, Message, ScreenKey, Subscription, Workspace, a11y,
    control_frames, event, inspector, keyboard, pointer_moved, pointer_pressed, shutdown, window,
};

impl App {
    // ---- subscriptions ----------------------------------------------------

    /// Whether a Control Desk drag is live, so pointer motion is heard.
    pub(crate) fn wants_pointer_motion(&self) -> bool {
        self.workspace == Workspace::Control
            && self.drag.is_dragging()
            && self.drag.screen() == Some(ScreenKey::Control)
    }

    /// `Program::subscription`.
    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            window::open_events().map(Message::WindowOpened),
            // RootFrame handles drawable sizes during redraw. iced skips the
            // redraw on a zero-sized surface, so hiding still comes by event.
            window::resize_events().filter_map(|(_, size)| {
                (size.width <= 0.0 || size.height <= 0.0).then_some(Message::WindowResized(size))
            }),
            window::close_requests().map(|_| Message::CloseRequested),
            window::events().filter_map(|(_, event)| match event {
                window::Event::Focused => Some(Message::WindowFocus(true)),
                window::Event::Unfocused => Some(Message::WindowFocus(false)),
                window::Event::Rescaled(factor) => Some(Message::ScaleFactor(factor)),
                _ => None,
            }),
            keyboard::listen().map(Message::Key),
            event::listen_with(pointer_pressed),
            // Both links run for the whole process; `close`
            // ends them at quit.
            self.links
                .audio()
                .map(|event| Message::AudioLink(LinkEvent::new(event))),
            self.links
                .deck()
                .map(|event| Message::DeckLink(LinkEvent::new(event))),
            // The inspector actor runs for the whole process, so
            // the quit's final `closed` RPC still goes out.
            // clone: the subscription owns its inputs.
            inspector::subscription(self.inspector_spec.clone()).map(Message::Inspector),
        ];
        if !self.shutting_down() {
            // The AT-SPI worker; it ends at once without a
            // session bus, and the window goes with its tree at quit.
            subscriptions.push(a11y::subscription().map(Message::A11y));
            subscriptions.push(shutdown::signals().map(Message::Signal));
            // The skin source's change stream (its 1 s poll).
            if let Some(skin) = &self.skin_follow {
                subscriptions.push(skin.subscription().map(Message::SkinChanged));
            }
            if self.workspace == Workspace::Control
                && let ControlSlot::Registered(screen) = &self.screens.control
                && (screen.needs_frame(self.now())
                    || self.drag.returning(self.now()).is_some()
                    || self.wants_pointer_motion())
            {
                subscriptions.push(control_frames());
            }
            // Pointer motion costs a view per event, so it is heard only
            // while a Control Desk drag needs it.
            if self.wants_pointer_motion() {
                subscriptions.push(event::listen_with(pointer_moved));
            }
        }
        #[cfg(feature = "instrument")]
        if let Some(instrument) = &self.instrument {
            subscriptions.push(instrument.subscription().map(Message::Instrument));
        }
        match &self.screens.audio {
            AudioSlot::Registered(screen) => {
                subscriptions.push(screen.subscription().map(Message::Audio));
            }
        }
        Subscription::batch(subscriptions)
    }
}
