//! Wire projections for device, backend and context status.

use super::{
    ArtworkClass, BTreeMap, BackendState, BackendStatus, BoundedVec, Capabilities, ContextDecision,
    ContextDecisionParts, ContextMode, ContextTransition, ContextTransitionParts, Count, DeckError,
    DeckInfo, Deployment, DeploymentDetail, DeploymentParts, DeviceId, DeviceState,
    DeviceStateParts, DeviceTypeId, Digest, DisplayState, DisplayStatus, DisplayStatusParts,
    ExternalText, IdentifyState, IdleIdentify, Int, Name, Reason, SelectionSource, Snapshot, Text,
    UniqueVec, device, normalise_external, status, wire_invariant,
};

pub(in super::super) fn project_status(
    backend: BackendStatus,
    ignored: usize,
) -> Result<status::DeckStatus, DeckError> {
    let state = match backend.state {
        BackendState::Stopped => status::BackendState::Stopped,
        BackendState::Starting => status::BackendState::Starting,
        BackendState::Discovering => status::BackendState::Discovering,
        BackendState::Ready => status::BackendState::Ready,
        BackendState::Unavailable => status::BackendState::Unavailable,
        BackendState::Stopping => status::BackendState::Stopping,
        _ => status::BackendState::Error,
    };
    let problem = backend.problem.map(|problem| match problem {
        myxstream_deck_hid::BackendProblem::OpenFailed => status::BackendProblem::OpenFailed,
        myxstream_deck_hid::BackendProblem::LibraryUnavailable => {
            status::BackendProblem::LibraryUnavailable
        }
        _ => status::BackendProblem::WriteFailed,
    });
    status::DeckStatus::new(status::DeckStatusParts {
        backend: status::Backend { state, problem },
        audio: status::AudioLink {
            link: status::AudioLinkState::Unavailable,
        },
        session_lock: status::SessionLock {
            available: false,
            locked: None,
            reason: status::LockReason::Unsupported,
        },
        theme_digest: Digest::new(
            "0000000000000000000000000000000000000000000000000000000000000000",
        )
        .map_err(|error| wire_invariant("project_status", "themeDigest", error, None))?,
        desktop_theme: false,
        follow_theme: true,
        store_problems: BoundedVec::new(Vec::new()).map_err(|error| {
            wire_invariant("project_status", "storeProblems", error.reason(), None)
        })?,
        more_store_problems: Int::new(0).ok_or_else(invariant)?,
        ignored_devices: count(ignored)?,
    })
    .map_err(|error| wire_invariant("project_status", "DeckStatus", error.reason(), None))
}

pub(in super::super) fn device_types() -> Result<BoundedVec<device::DeviceType, 0, 9>, DeckError> {
    let rows = myxstream_deck_model::device::descriptors()
        .iter()
        .map(|descriptor| {
            let id = descriptor_id(descriptor.id)?;
            Ok(device::DeviceType {
                id,
                name: Text::new(descriptor.name).map_err(|error| {
                    wire_invariant("device_types", "name", error.reason(), None)
                })?,
                key_columns: count(descriptor.key_cols)?,
                key_rows: count(descriptor.key_rows)?,
                key_count: count(descriptor.key_count())?,
                key_width: count(descriptor.key_size[0])?,
                key_height: count(descriptor.key_size[1])?,
                dial_count: count(descriptor.dials)?,
                touch_strip: descriptor.touch_strip,
                visual: descriptor.is_visual,
                usb: myxstream_ipc::dto::deck::values::Usb {
                    vid: Int::new(i64::from(descriptor.vid)).ok_or_else(invariant)?,
                    pid: Int::new(i64::from(descriptor.canonical_pid())).ok_or_else(invariant)?,
                },
                artwork_class: artwork_class(descriptor.id),
            })
        })
        .collect::<Result<Vec<_>, DeckError>>()?;
    BoundedVec::new(rows)
        .map_err(|error| wire_invariant("device_types", "deviceTypes", error.reason(), None))
}

pub(in super::super) fn context_mode(
    field: &'static str,
    value: &str,
) -> Result<ContextMode, DeckError> {
    match value {
        "disabled" => Ok(ContextMode::Disabled),
        "unavailable" => Ok(ContextMode::Unavailable),
        "self" => Ok(ContextMode::SelfFocused),
        "conflict" => Ok(ContextMode::Conflict),
        "rule" => Ok(ContextMode::Rule),
        "default" => Ok(ContextMode::Default),
        _ => Err(wire_invariant(
            "project_context_decision",
            field,
            Reason::UnknownValue,
            Some(value.len()),
        )),
    }
}

pub(in super::super) fn context_id(
    field: &'static str,
    value: Option<&str>,
) -> Result<Option<myxstream_core::values::Id>, DeckError> {
    value
        .map(|value| {
            myxstream_core::values::Id::new(value).map_err(|error| {
                wire_invariant("project_context_decision", field, error, Some(value.len()))
            })
        })
        .transpose()
}

pub(in super::super) fn context_text(value: &str) -> Result<ExternalText<256>, DeckError> {
    normalise_external(value, "").ok_or_else(invariant)
}

pub(in super::super) fn project_context_decision(
    state: &Snapshot,
    id: &myxstream_core::values::Id,
    collection: Option<&myxstream_deck_model::codec::deck_state::Collection>,
) -> Result<ContextDecision, DeckError> {
    const SITE: &str = "project_context_decision";

    let enabled = collection.is_some_and(|value| value.context.enabled);
    let history = state.context_transitions.get(id).filter(|_| enabled);
    let observation = history
        .and_then(|history| history.back())
        .map(|transition| &transition.context)
        .or(state.desktop_context.as_ref().filter(|_| enabled));
    let available = observation.is_some_and(|value| value.available);
    let decision = state.context_decisions.get(id).filter(|_| enabled);
    let mode = if enabled {
        decision.map_or(Ok(ContextMode::Unavailable), |value| {
            context_mode("mode", &value.mode)
        })?
    } else {
        ContextMode::Disabled
    };
    let effective_profile_id = context_id(
        "effectiveProfileId",
        decision
            .and_then(|value| value.effective_profile_id.as_deref())
            .or_else(|| {
                collection.and_then(|value| {
                    value
                        .live_profile_id
                        .as_ref()
                        .map(myxstream_core::values::Id::as_str)
                })
            }),
    )?;
    let rule_id = if mode == ContextMode::Rule {
        context_id(
            "ruleId",
            decision.and_then(|value| value.rule_id.as_deref()),
        )?
    } else {
        None
    };
    let conflict_rule_ids = if mode == ContextMode::Conflict {
        decision
            .into_iter()
            .flat_map(|value| &value.conflict_rule_ids)
            .map(|value| {
                myxstream_core::values::Id::new(value).map_err(|error| {
                    wire_invariant(SITE, "conflictRuleIds[]", error, Some(value.len()))
                })
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let last_rule_id = if mode == ContextMode::SelfFocused {
        context_id(
            "lastRuleId",
            history.and_then(|history| {
                history
                    .iter()
                    .rev()
                    .find(|entry| entry.decision.mode != "self")
                    .filter(|entry| entry.decision.mode == "rule")
                    .and_then(|entry| entry.decision.rule_id.as_deref())
                    .filter(|id| {
                        collection.is_some_and(|collection| {
                            collection
                                .context
                                .rules
                                .iter()
                                .any(|rule| rule.id.as_str() == *id)
                        })
                    })
            }),
        )?
    } else {
        None
    };
    let (application_class, workspace) = observation
        .filter(|value| value.available)
        .map_or(("", ""), |value| {
            (value.application_class.as_str(), value.workspace.as_str())
        });
    ContextDecision::new(ContextDecisionParts {
        enabled,
        available,
        mode,
        effective_profile_id,
        rule_id,
        conflict_rule_ids: UniqueVec::new(conflict_rule_ids)
            .map_err(|error| wire_invariant(SITE, "conflictRuleIds", error.reason(), None))?,
        application_class: context_text(application_class)?,
        workspace: context_text(workspace)?,
        last_rule_id,
    })
    .map_err(|error| wire_invariant(SITE, "ContextDecision", error.reason(), None))
}

pub(crate) fn context_result(
    state: &Snapshot,
    device_id: DeviceId,
) -> Result<device::ContextResult, DeckError> {
    if !state.catalog.state().devices.contains_key(device_id.id()) {
        return Err(DeckError::UnknownDeck(device_id));
    }
    let collection = state
        .catalog
        .state()
        .collections
        .get(device_id.id())
        .ok_or(DeckError::NotPrepared)?;
    let decision = project_context_decision(state, device_id.id(), Some(collection))?;
    let history = state
        .context_transitions
        .get(device_id.id())
        .filter(|_| collection.context.enabled);
    Ok(device::ContextResult {
        revision: state.revision,
        device_id,
        decision,
        transitions: project_context_history(history)?,
    })
}

pub(in super::super) fn project_context_history(
    history: Option<&std::collections::VecDeque<crate::engine::ContextTransition>>,
) -> Result<device::ContextTransitions, DeckError> {
    const SITE: &str = "project_context_history";
    let transitions = history
        .into_iter()
        .flatten()
        .map(|transition| {
            let mode = context_mode("transitions[].mode", &transition.decision.mode)?;
            ContextTransition::new(ContextTransitionParts {
                at: transition.at,
                mode,
                profile_id: context_id(
                    "transitions[].profileId",
                    transition.decision.effective_profile_id.as_deref(),
                )?,
                rule_id: if mode == ContextMode::Rule {
                    context_id(
                        "transitions[].ruleId",
                        transition.decision.rule_id.as_deref(),
                    )?
                } else {
                    None
                },
                application_class: context_text(&transition.context.application_class)?,
                workspace: context_text(&transition.context.workspace)?,
            })
            .map_err(|error| wire_invariant(SITE, "ContextTransition", error.reason(), None))
        })
        .collect::<Result<Vec<_>, DeckError>>()?;
    BoundedVec::new(transitions)
        .map_err(|error| wire_invariant(SITE, "transitions", error.reason(), None))
}

#[expect(
    clippy::too_many_lines,
    reason = "one complete checked DeviceState projection keeps its cross-member choices visible"
)]
pub(in super::super) fn project_device(
    state: &Snapshot,
    id: &myxstream_core::values::Id,
    record: &myxstream_deck_model::codec::deck_state::Device,
    connected: &BTreeMap<&str, &DeckInfo>,
) -> Result<DeviceState, DeckError> {
    const SITE: &str = "project_device";

    let descriptor = record.descriptor_id.registry();
    let supported = descriptor.is_some() || record.descriptor_id.virtual_grid().is_some();
    let live = connected.get(record.serial.as_str()).copied();
    let runtime_connected = record.virtual_device || live.is_some();
    // A device whose settings item
    // failed to load is still projected, with first-run defaults for
    // display only. Its gate stays unarmed (writes fail while the store is unloaded) and
    // `status.storeProblems` names the item, so one damaged file never takes
    // the whole snapshot, diagnostics or GUI down.
    let fallback;
    let settings = if let Some(settings) = state.settings.get(id) {
        settings
    } else {
        fallback = myxstream_deck_model::codec::device_settings::DeviceSettingsDocument::first_run(
            id.clone(), // clone: the display-only fallback owns its device identity.
        );
        &fallback
    };
    let mut effective_settings = settings.settings().clone(); // clone: virtual records without the optional table project canonical defaults.
    if record.virtual_device && effective_settings.virtual_surface.is_none() {
        effective_settings.virtual_surface =
            Some(myxstream_deck_model::codec::device_settings::VirtualSurface::default());
    }
    let settings_dto = crate::wire::device_settings(
        SITE,
        &effective_settings,
        record.descriptor_id.as_str(),
        !record.virtual_device
            && descriptor.map_or_else(
                || {
                    record
                        .observed_descriptor
                        .as_ref()
                        .is_some_and(|value| value.is_visual)
                },
                |value| value.is_visual,
            ),
    )?;
    let collection = state.catalog.state().collections.get(id);
    let orphaned_collection =
        !state.catalog.state().devices.contains_key(id) && collection.is_some();
    let model = if orphaned_collection {
        std::borrow::Cow::Borrowed("Needs attention")
    } else {
        crate::wire::device_model(record)
    };
    let settings_issue = state.device_settings_problem(id).map(|reason| {
        myxstream_ipc::dto::deck::common::StoredIssue {
            level: myxstream_ipc::dto::deck::common::StoredIssueLevel::Device,
            reason,
            path: myxstream_ipc::dto::deck::common::StoredIssuePath::shortened(&format!(
                "device_settings.{}",
                id.as_str()
            )),
        }
    });
    let prepared = record.invalid.is_none()
        && settings_issue.is_none()
        && collection.is_some_and(|value| value.invalid.is_none());
    let target = collection
        .filter(|_| prepared)
        .and_then(|value| value.live_target());
    // clone: display and deployment fields independently own selection identifiers.
    let live_profile_id = target.map(|(profile, _)| profile.clone());
    // clone: display and deployment fields independently own selection identifiers.
    let live_page_id = target.map(|(_, page)| page.clone());
    let display_state = if !runtime_connected {
        DisplayState::Offline
    } else if live_profile_id.is_some() {
        DisplayState::Awake
    } else {
        DisplayState::Unconfigured
    };
    let brightness = if !record.virtual_device
        && live.is_some()
        && descriptor.is_some_and(|value| value.is_visual)
    {
        Some(settings_dto.parts().brightness)
    } else {
        None
    };
    let detail = if live_profile_id.is_none() {
        DeploymentDetail::NothingLive
    } else if runtime_connected {
        DeploymentDetail::Submitted
    } else {
        DeploymentDetail::SavedOffline
    };
    let context = project_context_decision(
        state,
        id,
        collection.filter(|_| prepared).map(AsRef::as_ref),
    )?;
    let usb = if record.virtual_device {
        None
    } else {
        descriptor
            .map(|value| {
                Ok(myxstream_ipc::dto::deck::values::Usb {
                    vid: Int::new(i64::from(value.vid)).ok_or_else(invariant)?,
                    pid: Int::new(i64::from(
                        live.map_or(value.canonical_pid(), |info| info.product_id),
                    ))
                    .ok_or_else(invariant)?,
                })
            })
            .transpose()?
    };
    let (stored_issues, more_stored_issues) = myxstream_ipc::dto::deck::common::cap_stored_issues(
        settings_issue
            .into_iter()
            .chain(crate::wire::stored_device_issue(record))
            .chain(
                collection
                    .into_iter()
                    .flat_map(|collection| crate::wire::stored_collection_issues(collection)),
            )
            .collect(),
    );
    DeviceState::new(DeviceStateParts {
        stored_issues,
        more_stored_issues,
        orphaned_collection,
        // clone: the response device wrapper owns the catalogue identifier.
        device_id: DeviceId::new(id.clone()),
        serial: myxstream_ipc::dto::deck::values::Serial::new(record.serial.as_str()).map_err(
            |error| {
                wire_invariant(
                    SITE,
                    "serial",
                    error.reason(),
                    Some(record.serial.as_str().len()),
                )
            },
        )?,
        descriptor_id: Text::new(record.descriptor_id.as_str()).map_err(|error| {
            wire_invariant(
                SITE,
                "descriptorId",
                error.reason(),
                Some(record.descriptor_id.as_str().len()),
            )
        })?,
        supported,
        is_virtual: record.virtual_device,
        connected: runtime_connected,
        generation: if record.virtual_device {
            u64::try_from(record.virtual_generation.get())
                .ok()
                .and_then(Count::new)
                .unwrap_or(Count::MAX)
        } else {
            live.map_or(Count::ZERO, |value| {
                Count::new(value.generation).unwrap_or(Count::MAX)
            })
        },
        last_seen_at: None,
        model: Text::new(model.as_ref())
            .map_err(|error| wire_invariant(SITE, "model", error.reason(), None))?,
        usb,
        firmware: live
            .and_then(|value| value.firmware.as_deref())
            .map(|value| {
                ExternalText::new(value).map_err(|error| {
                    wire_invariant(SITE, "firmware", error.reason(), Some(value.len()))
                })
            })
            .transpose()?,
        name: settings_dto
            .parts()
            .name
            // clone: the response owns an optional configured name from the settings DTO.
            .clone()
            .unwrap_or(
                Name::new(model.as_ref())
                    .map_err(|error| wire_invariant(SITE, "name", error.reason(), None))?,
            ),
        capabilities: capabilities(record, descriptor),
        settings: settings_dto,
        display: DisplayStatus::new(DisplayStatusParts {
            state: display_state,
            hardware_brightness: brightness,
            lock_slept: false,
        })
        .map_err(|error| wire_invariant(SITE, "DisplayStatus", error.reason(), None))?,
        prepared,
        wash_slot: None,
        wash_epoch: None,
        // clone: live selection and deployment each expose owned identifiers.
        live_profile_id: live_profile_id.clone(),
        // clone: live selection and deployment each expose owned identifiers.
        live_page_id: live_page_id.clone(),
        deployment: Deployment::new(DeploymentParts {
            status: detail.status(),
            detail,
            // clone: deployment retains the selection also exposed at device level.
            profile_id: live_profile_id.clone(),
            // clone: deployment retains the selection also exposed at device level.
            page_id: live_page_id.clone(),
            published_revision: live_profile_id.as_ref().and_then(|profile| {
                collection
                    .and_then(|value| value.profiles.get(profile))
                    .and_then(|value| u64::try_from(value.revision.get()).ok())
                    .and_then(Count::new)
            }),
            desired_profile_id: live_profile_id,
            desired_page_id: live_page_id,
            selection_source: SelectionSource::User,
        })
        .map_err(|error| wire_invariant(SITE, "Deployment", error.reason(), None))?,
        context,
        identify: IdentifyState::Idle(IdleIdentify {}),
        render_error: None,
    })
    .map_err(|error| wire_invariant(SITE, "DeviceState", error.reason(), None))
}

pub(in super::super) fn capabilities(
    record: &myxstream_deck_model::codec::deck_state::Device,
    descriptor: Option<&myxstream_deck_model::device::DeviceDescriptor>,
) -> Capabilities {
    if let Some((columns, rows)) = record.descriptor_id.virtual_grid() {
        return Capabilities {
            key_columns: Count::new(columns as u64).unwrap_or(Count::MAX),
            key_rows: Count::new(rows as u64).unwrap_or(Count::MAX),
            key_count: Count::new((columns * rows) as u64).unwrap_or(Count::MAX),
            key_width: Count::new(96).unwrap_or(Count::MAX),
            key_height: Count::new(96).unwrap_or(Count::MAX),
            dial_count: Count::ZERO,
            touch_strip: false,
            visual: true,
            artwork_class: ArtworkClass::Xl,
        };
    }
    descriptor.map_or(
        Capabilities {
            key_columns: Count::ZERO,
            key_rows: Count::ZERO,
            key_count: Count::ZERO,
            key_width: Count::ZERO,
            key_height: Count::ZERO,
            dial_count: Count::ZERO,
            touch_strip: false,
            visual: false,
            artwork_class: ArtworkClass::None,
        },
        |value| Capabilities {
            key_columns: Count::new(u64::from(value.key_cols)).unwrap_or(Count::MAX),
            key_rows: Count::new(u64::from(value.key_rows)).unwrap_or(Count::MAX),
            key_count: Count::new(u64::try_from(value.key_count()).unwrap_or(u64::MAX))
                .unwrap_or(Count::MAX),
            key_width: Count::new(u64::from(value.key_size[0])).unwrap_or(Count::MAX),
            key_height: Count::new(u64::from(value.key_size[1])).unwrap_or(Count::MAX),
            dial_count: if record.virtual_device {
                Count::ZERO
            } else {
                Count::new(u64::from(value.dials)).unwrap_or(Count::MAX)
            },
            touch_strip: value.touch_strip && !record.virtual_device,
            visual: value.is_visual,
            artwork_class: artwork_class(value.id),
        },
    )
}

pub(in super::super) fn artwork_class(id: &str) -> ArtworkClass {
    let class = myxstream_deck_model::device::by_id(id)
        .and_then(crate::bundled_screensavers::artwork_class);
    match class {
        Some("mini") => ArtworkClass::Mini,
        Some("xl") => ArtworkClass::Xl,
        Some("plus") => ArtworkClass::Plus,
        Some("neo") => ArtworkClass::Neo,
        None if id == "streamdeck-pedal" => ArtworkClass::None,
        _ => ArtworkClass::Mk2,
    }
}

pub(in super::super) fn descriptor_id(id: &str) -> Result<DeviceTypeId, DeckError> {
    match id {
        "streamdeck-original" => Ok(DeviceTypeId::Original),
        "streamdeck-mk2" => Ok(DeviceTypeId::Mk2),
        "streamdeck-mini" => Ok(DeviceTypeId::Mini),
        "streamdeck-xl" => Ok(DeviceTypeId::Xl),
        "streamdeck-plus" => Ok(DeviceTypeId::Plus),
        "streamdeck-neo" => Ok(DeviceTypeId::Neo),
        "streamdeck-pedal" => Ok(DeviceTypeId::Pedal),
        "streamdeck-plus-xl" => Ok(DeviceTypeId::PlusXl),
        "streamdeck-studio" => Ok(DeviceTypeId::Studio),
        _ => Err(wire_invariant(
            "device_types",
            "id",
            Reason::UnknownValue,
            Some(id.len()),
        )),
    }
}

pub(in super::super) fn count(value: impl TryInto<u64>) -> Result<Count, DeckError> {
    value
        .try_into()
        .ok()
        .and_then(Count::new)
        .ok_or_else(invariant)
}

pub(in super::super) const fn invariant() -> DeckError {
    DeckError::Internal("admitted runtime state did not fit its wire DTO")
}
