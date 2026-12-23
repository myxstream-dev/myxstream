//! Captions and recovery actions for invalid saved profile records.

use super::{
    ButtonVariant, Column, Event, Length, OmBadge, OmDivider, OmText, ProfileState, ViewCtx, Wrap,
    action_owned, ids, row,
};
use myxstream_ipc::dto::deck::authoring::CollectionHeader;
use myxstream_ipc::dto::deck::common::StoredIssue;
use myxstream_widgets::theme::Skin;

pub(super) fn badge<'a>(
    row: iced::widget::Row<'a, Event>,
    profile: &ProfileState,
    skin: &'a Skin,
) -> iced::widget::Row<'a, Event> {
    if profile.parts().invalid.is_some() {
        row.push(OmBadge::new("Unavailable", skin))
    } else {
        row
    }
}

pub(super) fn detail<'a>(
    ctx: &ViewCtx<'a>,
    mut column: Column<'a, Event>,
    profile: &ProfileState,
    collection: Option<&CollectionHeader>,
) -> Column<'a, Event> {
    let skin = ctx.skin;
    column = column.push(OmDivider::new(skin));
    if let Some(issue) = &profile.parts().invalid {
        column = column.push(OmText::new(caption("Unavailable", issue), skin).wrap(Wrap::Word));
    }
    let Some(collection) = collection else {
        return column;
    };
    let policy = collection.parts().context.parts();
    if let Some(issue) = &policy.invalid_default {
        column = column.push(OmText::new(caption("Invalid default", issue), skin).wrap(Wrap::Word));
    }
    for rule in policy.rules.as_slice() {
        let Some(issue) = &rule.invalid else { continue };
        column = column.push(row![
            OmText::new(
                caption(&format!("{} · Invalid", rule.name.as_str()), issue),
                skin
            )
            .wrap(Wrap::Word)
            .width(Length::Fill),
            action_owned(
                ctx,
                "Remove",
                format!("{}{}", ids::MAPPING_REMOVE_PREFIX, rule.id),
                ButtonVariant::Secondary,
                true,
                // clone: the removal event owns the invalid rule's id.
                Event::RemoveRule(rule.id.clone()),
            ),
        ]);
    }
    column
}

fn caption(label: &str, issue: &StoredIssue) -> String {
    format!(
        "{label} · {} · {}",
        issue.reason.token(),
        issue.path.as_str()
    )
}
