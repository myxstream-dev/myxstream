//! Audio control row publication and live and retained target projection.

use super::{
    Arc, AudioTargetAppearance, AudioTargets, BTreeSet, ControlRow, ControlRows, ControlTarget,
    HostControlRow, RetainedTargets, Session, watch,
};

pub(super) fn publish_rows(controls: &watch::Sender<Arc<ControlRows>>, session: &Session) {
    let mut rows = session
        .rows
        .iter()
        .map(|(target, applied)| (target_key(target), &applied.host))
        .collect::<Vec<_>>();
    rows.sort_by_key(|(key, _)| *key);
    let rows = rows
        .into_iter()
        .map(|(_, row)| row.clone()) // clone: the published snapshot owns its rows; the index keeps its memo.
        .collect();
    let next = ControlRows {
        connected: true,
        error: String::new(),
        rows,
    };
    controls.send_if_modified(|current| {
        if current.as_ref() == &next {
            false
        } else {
            *current = Arc::new(next);
            true
        }
    });
}

/// Publishes the listed targets and the retained ones, as listed.
pub(super) fn publish_targets(targets: &watch::Sender<Arc<AudioTargets>>, session: &Session) {
    let mut appearances = active_target_appearances(session);
    appearances.extend(
        session.retained_targets.appearances().cloned(), // clone: the published snapshot owns retained appearances beyond this session update.
    );
    send_targets(targets, true, appearances);
}

/// Publishes only the retained targets, unlisted, while audiod is away.
pub(super) fn publish_unlisted_targets(
    targets: &watch::Sender<Arc<AudioTargets>>,
    retained: &RetainedTargets,
) {
    send_targets(
        targets,
        false,
        retained.appearances().cloned().collect(), // clone: the published snapshot owns the retained appearances.
    );
}

fn send_targets(
    targets: &watch::Sender<Arc<AudioTargets>>,
    listed: bool,
    mut appearances: Vec<AudioTargetAppearance>,
) {
    appearances.sort_by(|left, right| {
        appearance_fields(&left.target).cmp(&appearance_fields(&right.target))
    });
    let next = AudioTargets {
        listed,
        appearances,
    };
    targets.send_if_modified(|current| {
        if current.as_ref() == &next {
            false
        } else {
            *current = Arc::new(next);
            true
        }
    });
}

/// Drops retained entries for targets the new session lists.
pub(super) fn forget_listed_targets(session: &mut Session) {
    for appearance in active_target_appearances(session) {
        session
            .retained_targets
            .forget(&appearance_key(&appearance.target));
    }
}

/// Ends a session's listing: every target it listed joins its retained
/// ones, unavailable. Sends go in first and channels last, so a full store
/// evicts send names before channel and mix names.
pub(super) fn retain_session_targets(session: &mut Session) -> RetainedTargets {
    let mut retained = std::mem::take(&mut session.retained_targets);
    for appearance in active_target_appearances(session).into_iter().rev() {
        retained.retain(appearance);
    }
    retained
}

pub(super) fn active_target_appearances(session: &Session) -> Vec<AudioTargetAppearance> {
    let mut appearances = Vec::with_capacity(
        session.channels.len() + session.mixes.len() + session.channels.len() * session.mixes.len(),
    );
    for channel in session.channels.values() {
        appearances.push(AudioTargetAppearance {
            target: audio_target("input", Some(channel.id.as_str()), None),
            name: channel.name.as_str().to_owned(),
            available: true,
            icon: enum_token(&channel.icon),
            destination_icon: None,
            role: enum_token(&channel.colour),
        });
    }
    for mix in session.mixes.values() {
        appearances.push(AudioTargetAppearance {
            target: audio_target("output", None, Some(mix.id.as_str())),
            name: mix.name.as_str().to_owned(),
            available: true,
            icon: enum_token(&mix.icon),
            destination_icon: None,
            role: enum_token(&mix.colour),
        });
    }
    for channel in session.channels.values() {
        for mix in session.mixes.values() {
            appearances.push(AudioTargetAppearance {
                target: audio_target("mix", Some(channel.id.as_str()), Some(mix.id.as_str())),
                name: format!("{} → {}", channel.name.as_str(), mix.name.as_str()),
                available: true,
                icon: enum_token(&channel.icon),
                destination_icon: Some(enum_token(&mix.icon)),
                role: enum_token(&channel.colour),
            });
        }
    }
    appearances
}

pub(super) fn reconcile_retained_targets(
    session: &mut Session,
    previous: Vec<AudioTargetAppearance>,
) {
    let active = active_target_appearances(session);
    let active_keys = active
        .iter()
        .map(|appearance| appearance_key(&appearance.target))
        .collect::<BTreeSet<_>>();
    for appearance in previous {
        if !active_keys.contains(&appearance_key(&appearance.target)) {
            session.retained_targets.retain(appearance);
        }
    }
    for key in active_keys {
        session.retained_targets.forget(&key);
    }
}

pub(super) fn appearance_key(target: &serde_json::Map<String, serde_json::Value>) -> String {
    let (kind, channel, mix) = appearance_fields(target);
    format!("{kind}\0{channel}\0{mix}")
}

fn appearance_fields(target: &serde_json::Map<String, serde_json::Value>) -> (&str, &str, &str) {
    let field = |name| {
        target
            .get(name)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
    };
    (field("kind"), field("channelId"), field("mixId"))
}

pub(super) fn audio_target(
    kind: &str,
    channel_id: Option<&str>,
    mix_id: Option<&str>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut target = serde_json::Map::new();
    target.insert("kind".into(), serde_json::Value::String(kind.to_owned()));
    if let Some(channel_id) = channel_id {
        target.insert(
            "channelId".into(),
            serde_json::Value::String(channel_id.to_owned()),
        );
    }
    if let Some(mix_id) = mix_id {
        target.insert("mixId".into(), serde_json::Value::String(mix_id.to_owned()));
    }
    target
}

fn enum_token(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(token)) => token,
        _ => String::new(),
    }
}

fn target_key(target: &ControlTarget) -> (&'static str, Option<&str>, Option<&str>) {
    match target {
        ControlTarget::Input { channel_id } => ("input", Some(channel_id.as_str()), None),
        ControlTarget::Mix { channel_id, mix_id } => {
            ("mix", Some(channel_id.as_str()), Some(mix_id.as_str()))
        }
        ControlTarget::Output { mix_id } => ("output", None, Some(mix_id.as_str())),
    }
}

pub(super) fn host_row(row: &ControlRow) -> HostControlRow {
    let (kind, channel_id, mix_id) = target_key(row.target());
    HostControlRow {
        target: audio_target(kind, channel_id, mix_id),
        name: row.name().as_str().to_owned(),
        volume: row.volume(),
        muted: row.muted(),
        available: row.available(),
        monitored: row.monitored(),
        routed: row.routed(),
        status: enum_token(&row.status()),
    }
}
