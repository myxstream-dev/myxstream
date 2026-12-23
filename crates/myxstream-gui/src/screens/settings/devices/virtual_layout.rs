//! Virtual deck placement, monitor and workspace controls.

use super::{
    ADD_VIRTUAL_STEPPER_WIDTH, Align, Alignment, ButtonVariant, ChipKind, Column, DesktopOutput,
    Element, Event, FocusId, GRID_PREVIEW_KEY, Length, MenuEvent, MenuTarget, OmChip,
    OmSectionLabel, OmSelect, OmText, Role, Row, SelectOption, SemanticWidget, Semantics, Space,
    SurfaceStatus, TabItem, VIRTUAL_COORDINATE_MAX, ViewCtx, VirtualEdge, VirtualPlacement,
    VirtualSurface, WorkspaceName, column, container, focus_button, row,
};

pub(super) fn rounded_i64(value: f64, minimum: i64, maximum: i64) -> Option<i64> {
    value
        .is_finite()
        .then(|| value.round().clamp(to_f64(minimum), to_f64(maximum)))
        .and_then(|value| format!("{value:.0}").parse().ok())
}

pub(super) fn to_f64(value: i64) -> f64 {
    u16::try_from(value).map_or(0.0, f64::from)
}

/// Fill is not offered: a stored `fill` shows, and
/// loads in deckd, as docked.
pub(super) const fn placement_key(value: VirtualPlacement) -> &'static str {
    match value {
        VirtualPlacement::Floating => "floating",
        VirtualPlacement::Docked => "docked",
    }
}

pub(super) fn placement_from_key(value: &str) -> VirtualPlacement {
    match value {
        "floating" => VirtualPlacement::Floating,
        _ => VirtualPlacement::Docked,
    }
}

/// What a switch to Floating names.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum FloatingWorkspace {
    /// The stored workspace serves; the patch names none.
    Stored,
    /// The workspace the deck's monitor shows now.
    Name(WorkspaceName),
    /// No workspace is known or stored: deckd would refuse the switch.
    Unavailable,
}

/// The workspace a switch to Floating names: the one the deck's monitor
/// shows, unless the deck already stores one of that monitor's; the stored
/// one when the monitor is not a known output (deckd uses it); and
/// unavailable when there is neither.
pub(super) fn floating_workspace(
    outputs: &[DesktopOutput],
    surface: &VirtualSurface,
) -> FloatingWorkspace {
    if let Some(output) = outputs
        .iter()
        .find(|output| output.name == surface.monitor.as_str())
    {
        if output
            .workspaces
            .iter()
            .any(|name| name == surface.workspace.as_str())
        {
            return FloatingWorkspace::Stored;
        }
        if let Some(name) = output
            .active_workspace
            .clone() // clone: the patch owns the name.
            .and_then(|name| WorkspaceName::new(name).ok())
        {
            return FloatingWorkspace::Name(name);
        }
    }
    if surface.workspace.as_str().is_empty() {
        FloatingWorkspace::Unavailable
    } else {
        FloatingWorkspace::Stored
    }
}

/// Docked and Floating; Floating disabled when it cannot be chosen.
pub(super) fn placement_tabs(floating_disabled: bool) -> [TabItem<'static>; 2] {
    [
        TabItem::new("docked", "Docked"),
        TabItem::new("floating", "Floating").disabled(floating_disabled),
    ]
}

/// PLACEMENT's help (mock-up `design/virtual-deck.html`).
/// Show/Hide's help.
pub(super) const VISIBILITY_HELP: &str = "Drag the handle band to move it. The toggle key brings a hidden deck to the workspace you are on and updates Workspace here.";

pub(super) const PLACEMENT_HELP: &str = "Docked: an edge of one monitor, shown on all its workspaces. Floating: a movable panel that stays on one workspace.";

/// The live grid preview: `columns × rows` key tiles on the
/// preview ground.
pub(super) fn grid_preview<'a>(
    skin: &'a myxstream_widgets::theme::Skin,
    columns: i64,
    rows: i64,
    object_name: &'static str,
) -> Element<'a, Event> {
    let gap = skin.metrics().space(3.0);
    let mut grid = Column::new().spacing(gap);
    for _ in 0..rows.clamp(1, 8) {
        let mut line = Row::new().spacing(gap);
        for _ in 0..columns.clamp(1, 8) {
            line = line.push(OmChip::new(
                Space::new()
                    .width(Length::Fixed(GRID_PREVIEW_KEY))
                    .height(Length::Fixed(GRID_PREVIEW_KEY)),
                ChipKind::Tile,
                skin,
            ));
        }
        grid = grid.push(line);
    }
    let mut semantics = Semantics::new("XVirtualGridPreview", Role::Image);
    semantics.object_name = Some(object_name.to_owned());
    semantics.name = Some(format!("{columns} × {rows} keys"));
    SemanticWidget::new(
        semantics,
        OmChip::new(
            container(grid).padding(skin.metrics().space(6.0)),
            ChipKind::Preview,
            skin,
        ),
    )
    .into()
}

pub(super) const fn edge_key(value: VirtualEdge) -> &'static str {
    match value {
        VirtualEdge::Top => "top",
        VirtualEdge::Bottom => "bottom",
        VirtualEdge::Left => "left",
        VirtualEdge::Right => "right",
    }
}

pub(super) fn edge_from_key(value: &str) -> Option<VirtualEdge> {
    match value {
        "top" => Some(VirtualEdge::Top),
        "bottom" => Some(VirtualEdge::Bottom),
        "left" => Some(VirtualEdge::Left),
        "right" => Some(VirtualEdge::Right),
        _ => None,
    }
}

pub(super) const fn edge_options() -> [(&'static str, &'static str); 4] {
    [
        ("top", "Top"),
        ("bottom", "Bottom"),
        ("left", "Left"),
        ("right", "Right"),
    ]
}

/// MONITOR's options: the connected outputs as "<name> · <width>
/// × <height>" where the desktop gives the size, and a stored output that
/// is not connected as "<name> (not connected)"; never "Any".
pub(super) fn monitor_select_options(
    monitors: &[String],
    outputs: &[DesktopOutput],
    current: &str,
) -> Vec<SelectOption<'static>> {
    monitor_rows(monitors, outputs, current)
        .into_iter()
        .map(|(value, label)| SelectOption::new(value, label))
        .collect()
}

/// MONITOR's `(value, label)` rows, shared by the select and its menu.
pub(super) fn monitor_rows(
    monitors: &[String],
    outputs: &[DesktopOutput],
    current: &str,
) -> Vec<(String, String)> {
    (!current.is_empty() && !monitors.iter().any(|monitor| monitor == current))
        .then(|| (current.to_owned(), format!("{current} (not connected)")))
        .into_iter()
        .chain(monitors.iter().map(|monitor| {
            let label = outputs
                .iter()
                .find(|output| output.name == *monitor)
                .map_or_else(
                    // clone: rows own their value and label.
                    || monitor.clone(),
                    |output| format!("{monitor} · {} × {}", output.width, output.height),
                );
            // clone: as above.
            (monitor.clone(), label)
        }))
        .collect()
}

/// The WORKSPACE select: `rows` from [`workspace_rows`].
pub(super) fn workspace_select<'a>(
    ctx: &ViewCtx<'a>,
    rows: Vec<(String, String)>,
    value: &str,
    object: &'static str,
    target: MenuTarget,
    open: bool,
) -> Element<'a, Event> {
    let focus = FocusId(object.to_owned());
    column![
        OmSectionLabel::new("WORKSPACE", ctx.skin),
        OmSelect::new(
            rows.into_iter()
                .map(|(value, label)| SelectOption::new(value, label)),
            value.to_owned(),
            ctx.skin
        )
        .width(Length::Fill)
        .open(open)
        .placeholder("Workspaces unavailable")
        .accessible_name("Virtual deck workspace")
        .object_name(object)
        .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the select owns its focus id.
        .ring_visible(ctx.focus.shows_ring(&focus))
        .on_open(move |anchor| Event::OpenMenu(target, anchor))
        .on_close(Event::Menu(target, MenuEvent::Close)),
    ]
    .spacing(ctx.skin.metrics().space(4.0))
    .width(Length::Fill)
    .into()
}

/// WORKSPACE's rows: `monitor`'s workspaces by name, the one it
/// shows suffixed "· current", then a stored workspace the desktop does
/// not list.
pub(super) fn workspace_rows(
    outputs: &[DesktopOutput],
    monitor: &str,
    current: &str,
) -> Vec<(String, String)> {
    let output = outputs.iter().find(|output| output.name == monitor);
    let mut rows: Vec<(String, String)> = output
        .map(|output| {
            output
                .workspaces
                .iter()
                .map(|workspace| {
                    let label = if output.active_workspace.as_deref() == Some(workspace.as_str()) {
                        format!("{workspace} · current")
                    } else {
                        // clone: rows own their value and label.
                        workspace.clone()
                    };
                    // clone: as above.
                    (workspace.clone(), label)
                })
                .collect()
        })
        .unwrap_or_default();
    if !current.is_empty() && !rows.iter().any(|(value, _)| value == current) {
        rows.push((current.to_owned(), current.to_owned()));
    }
    rows
}

pub(super) fn edge_select_options() -> Vec<SelectOption<'static>> {
    edge_options()
        .into_iter()
        .map(|(value, label)| SelectOption::new(value, label))
        .collect()
}

/// One Grid stepper of the Add virtual deck form: its label, then
/// `[−] n [+]` in a 120 px box with the value centred. `ids` are the
/// value's, the decrement's and the increment's object names.
pub(super) fn stepper<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    value: i64,
    ids: (&'static str, &'static str, &'static str),
    enabled: (bool, bool),
    event: fn(i32) -> Event,
) -> Element<'a, Event> {
    let (value_id, down_id, up_id) = ids;
    let (down_enabled, up_enabled) = enabled;
    column![
        OmSectionLabel::new(label, ctx.skin),
        row![
            focus_button(
                ctx,
                "−",
                down_id,
                ButtonVariant::Outline,
                down_enabled,
                event(-1),
            ),
            OmText::new(value.to_string(), ctx.skin)
                .align(Align::Center)
                .object_name(value_id)
                .width(Length::Fill),
            focus_button(
                ctx,
                "+",
                up_id,
                ButtonVariant::Outline,
                up_enabled,
                event(1),
            ),
        ]
        .spacing(ctx.skin.metrics().space(6.0))
        .align_y(Alignment::Center)
        .width(Length::Fixed(ADD_VIRTUAL_STEPPER_WIDTH)),
    ]
    .spacing(ctx.skin.metrics().space(4.0))
    .width(Length::Fill)
    .into()
}

/// `controlDeviceSurfaceStatus`: "On screen" only while
/// the surface runs and stored visibility is true; "Checking…" until the
/// first answer.
pub(in super::super) fn surface_status_text(
    status: Option<&SurfaceStatus>,
    visible: bool,
    monitor: &str,
) -> String {
    match status {
        Some(SurfaceStatus::Running { .. }) if visible => {
            if monitor.is_empty() {
                "On screen".to_owned()
            } else {
                format!("On screen · {monitor}")
            }
        }
        Some(SurfaceStatus::Running { .. }) => "Hidden".to_owned(),
        Some(SurfaceStatus::Stopped) => "Not running".to_owned(),
        Some(SurfaceStatus::Unavailable(reason)) => format!("Unavailable: {reason}"),
        None => "Checking…".to_owned(),
    }
}

/// The floating surface coordinate steppers: 0…16384 in
/// eight-logical-pixel steps.
pub(super) fn coordinate_stepper<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    value: i64,
    value_id: &'static str,
    down_id: &'static str,
    up_id: &'static str,
    event: fn(i32) -> Event,
) -> Element<'a, Event> {
    column![
        OmSectionLabel::new(label, ctx.skin),
        row![
            focus_button(
                ctx,
                "−",
                down_id,
                ButtonVariant::Outline,
                value > 0,
                event(-1),
            ),
            OmText::new(value.to_string(), ctx.skin)
                .object_name(value_id)
                .width(Length::Fill),
            focus_button(
                ctx,
                "+",
                up_id,
                ButtonVariant::Outline,
                value < VIRTUAL_COORDINATE_MAX,
                event(1),
            ),
        ]
        .spacing(ctx.skin.metrics().space(6.0))
        .align_y(Alignment::Center),
    ]
    .spacing(ctx.skin.metrics().space(6.0))
    .width(Length::Fill)
    .into()
}
