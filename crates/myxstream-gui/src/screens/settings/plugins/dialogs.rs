//! Plugin sheet, installation consent and removal disclosure.

use iced::widget::{Column, Row, Space, column, container, row};
use iced::{Alignment, Length};
use myxstream_ipc::dto::plugin::installed::{CAPABILITY_WARNING, CONSENT, Runtime, Status};
use myxstream_widgets::om::{ButtonVariant, OmDialog, OmScrim, OmScrollView};
use myxstream_widgets::text::{OmText, TextRole, Wrap};

use super::view::{action, icon, runtime, secondary};
use super::{
    CONFIRM_INSET, CONFIRM_WIDE, Dialog, DialogKind, Event, InstallPreview, PLUGIN_CONFIRM_ENTRY,
    PreparedRemoval, State, UNAVAILABLE, Work, ids,
};
use crate::app::ViewCtx;
use crate::models::overlay::OverlayEntry;
use crate::screens::{OverlayContent, Placement};

impl State {
    /// The Control Desk mounts this same manager above its cover.
    pub fn route_sheet<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let header = container(
            OmText::new("Manage Stream Deck plugins", skin)
                .role(TextRole::Title)
                .bold(),
        )
        .padding(skin.metrics().space(16.0));
        let footer = container(row![
            Space::new().width(Length::Fill),
            action(
                ctx,
                "Close",
                ids::ROUTE_CLOSE,
                ButtonVariant::Outline,
                true,
                Event::CloseRoute
            )
            .mnemonic("c"),
        ])
        .padding(skin.metrics().space(16.0));
        let dialog = OmDialog::new(self.view(ctx), skin)
            .object_name(ids::ROUTE)
            .title("Manage Stream Deck plugins")
            .width(
                super::super::DIALOG_WIDTH
                    .min((ctx.window_size.width - super::super::WINDOW_INSET).max(0.0)),
            )
            .height(
                super::super::DIALOG_HEIGHT
                    .min((ctx.window_size.height - super::super::WINDOW_INSET).max(0.0)),
            )
            .header(header)
            .footer(footer)
            .dismiss_on_outside(false)
            .native_child(ctx.overlays.swallows_keys())
            .on_dismiss(|_| Event::CloseRoute);
        OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(skin))
    }

    pub fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Event>> {
        if entry.id.as_str() != PLUGIN_CONFIRM_ENTRY {
            return None;
        }
        let skin = ctx.skin;
        let background = matches!(
            self.dialog,
            Some(Dialog::Working(Work::Install | Work::Remove))
        );
        let (kind, mut contents, confirm) = match self.dialog.as_ref()? {
            Dialog::Inspect(prepared, generation) => {
                let mut content = install(prepared, ctx, &self.icons);
                let supported = prepared.report.summary.runtime != Runtime::Unsupported;
                let connected = self
                    .ready(ctx.deck)
                    .is_some_and(|handle| handle.generation() == *generation);
                if !connected {
                    let error = ctx.deck.plugins().error.as_deref().unwrap_or(UNAVAILABLE);
                    content = content.push(OmText::new(error, skin).wrap(Wrap::Word));
                }
                (
                    DialogKind::Install,
                    content,
                    (supported && connected).then_some(("Install", ButtonVariant::Primary)),
                )
            }
            Dialog::Remove(prepared, generation) => {
                let mut content = removal(prepared, ctx);
                let connected = self
                    .ready(ctx.deck)
                    .is_some_and(|handle| handle.generation() == *generation);
                if !connected {
                    let error = ctx.deck.plugins().error.as_deref().unwrap_or(UNAVAILABLE);
                    content = content.push(OmText::new(error, skin).wrap(Wrap::Word));
                }
                (
                    DialogKind::Remove,
                    content,
                    connected.then_some(("Remove", ButtonVariant::Danger)),
                )
            }
            Dialog::Working(work) => {
                let text = match work {
                    Work::Inspect => "Inspecting plugin…",
                    Work::Install => "Installing plugin…",
                    Work::Preview => "Preparing removal preview…",
                    Work::Remove => "Removing plugin…",
                    Work::Row => return None,
                };
                (work.dialog()?, column![OmText::new(text, skin)], None)
            }
            Dialog::Error(kind, text) => (
                *kind,
                column![OmText::new(text.as_str(), skin).wrap(Wrap::Word)],
                None,
            ),
        };
        if background {
            contents = contents.push(OmText::new("This continues in the background.", skin));
        }
        let title = match kind {
            DialogKind::Install => "Install plugin",
            DialogKind::Remove => "Remove installed plugin?",
        };
        let padding = skin.metrics().space(16.0);
        let header =
            container(OmText::new(title, skin).role(TextRole::Title).bold()).padding(padding);
        let dismiss = if background { "Close" } else { "Cancel" };
        let footer = container(confirmation_actions(ctx, dismiss, confirm)).padding(padding);
        let body = OmScrollView::new(
            container(contents.spacing(skin.metrics().space(8.0))).padding(padding),
            skin,
        )
        .height(Length::Shrink);
        let body = container(body)
            .max_height((ctx.window_size.height - skin.metrics().space(160.0)).max(0.0));
        let dialog = OmDialog::new(body, skin)
            .object_name(PLUGIN_CONFIRM_ENTRY)
            .title(title)
            .width(CONFIRM_WIDE.min((ctx.window_size.width - CONFIRM_INSET).max(0.0)))
            .header(header)
            .footer(footer)
            .dismiss_on_outside(true)
            .native_child(ctx.overlays.swallows_keys())
            .on_dismiss(|_| Event::Cancel);
        Some(OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(skin)))
    }
}

fn confirmation_actions<'a>(
    ctx: &ViewCtx<'a>,
    dismiss: &'static str,
    confirm: Option<(&'static str, ButtonVariant)>,
) -> Row<'a, Event> {
    let controls = row![
        Space::new().width(Length::Fill),
        action(
            ctx,
            dismiss,
            ids::CONFIRM_CANCEL,
            ButtonVariant::Outline,
            true,
            Event::Cancel
        )
        .mnemonic("c"),
    ]
    .spacing(ctx.skin.metrics().space(8.0));
    if let Some((label, variant)) = confirm {
        return controls.push(action(
            ctx,
            label,
            ids::CONFIRM,
            variant,
            true,
            Event::Confirm,
        ));
    }
    controls
}

fn install<'a>(
    preview: &'a InstallPreview,
    ctx: &ViewCtx<'a>,
    icons: &myxstream_widgets::icons::BundledIcons,
) -> Column<'a, Event> {
    let skin = ctx.skin;
    let report = &preview.report;
    let summary = &report.summary;
    let mut runtime_text = match summary.runtime {
        Runtime::Unsupported => Status::Unsupported.label(),
        kind => runtime(kind),
    }
    .to_owned();
    if let (Runtime::Node, Some(version)) = (summary.runtime, summary.node_version.as_deref()) {
        runtime_text = format!("{runtime_text} ({version})");
    }
    let mut content = column![
        row![
            icon(preview.icon.as_ref(), ctx, icons),
            column![
                OmText::new(summary.name.as_deref().unwrap_or(summary.id.as_str()), skin)
                    .bold()
                    .wrap(Wrap::Word),
                secondary(
                    format!(
                        "{} · {}",
                        summary.author.as_deref().unwrap_or(""),
                        summary.version.as_deref().unwrap_or("")
                    ),
                    ctx
                ),
                OmText::new(runtime_text, skin).wrap(Wrap::Word),
            ]
        ]
        .align_y(Alignment::Start)
        .spacing(skin.metrics().space(12.0)),
        secondary(preview.path.as_str(), ctx),
    ];
    if let Some(old) = &report.previous_version {
        content =
            content.push(OmText::new(format!("Replaces version {old}"), skin).wrap(Wrap::Word));
    }
    if let Some(reason) = &summary.unsupported_reason {
        content = content.push(OmText::new(reason.as_str(), skin).wrap(Wrap::Word));
    }
    if !summary.actions.is_empty() {
        content = content.push(OmText::new("Actions", skin).bold());
        for action in &summary.actions {
            let name = action
                .name
                .as_deref()
                .or(action.uuid.as_deref())
                .unwrap_or("Unnamed action");
            content = content.push(secondary(
                format!("{name} · {}", action.controllers.join(", ")),
                ctx,
            ));
        }
    }
    content = content.push(OmText::new(CONSENT, skin).wrap(Wrap::Word));
    let notices = summary.unprovided_capabilities.as_slice();
    if summary.runtime != Runtime::Unsupported && !notices.is_empty() {
        for notice in notices {
            content = content.push(secondary(notice.label.as_str(), ctx));
        }
        content = content.push(OmText::new(CAPABILITY_WARNING, skin).wrap(Wrap::Word));
    }
    content
}

fn removal<'a>(prepared: &'a PreparedRemoval, ctx: &ViewCtx<'a>) -> Column<'a, Event> {
    let skin = ctx.skin;
    let target = &prepared.target;
    let preview = &prepared.preview;
    let total = preview.assigned_controls.get();
    let mut content = column![
        OmText::new(
            format!("Remove {} · {}?", target.name, target.version),
            skin
        )
        .wrap(Wrap::Word)
    ];
    if total != 0 {
        content = content.push(
            OmText::new(
                format!("{total} assigned controls will stay in place and show Missing."),
                skin,
            )
            .wrap(Wrap::Word),
        );
    }
    content = content.push(OmText::new(preview.settings_notice(), skin).wrap(Wrap::Word));
    let mut group = None;
    let mut listed = 0_u64;
    // Only the first 50 locations are listed, which keeps a large disclosure usable.
    for location in preview.locations.as_slice().iter().take(50) {
        let identity = (&location.deck_id, &location.profile_id);
        if group != Some(identity) {
            group = Some(identity);
            content = content.push(
                OmText::new(
                    format!("{} · {}", location.deck_name, location.profile_name),
                    skin,
                )
                .bold()
                .wrap(Wrap::Word),
            );
        }
        content = content.push(secondary(location.control_label(), ctx));
        listed += 1;
    }
    let more = total.saturating_sub(listed);
    if more > 0 {
        content = content.push(secondary(format!("and {more} more"), ctx));
    }
    content
}
