//! AI usage record admission, caching and snapshot projection.

use std::io::Read;

use super::{
    AI_USAGE_INTERVAL, AiUsageAgent, AiUsageCache, AiUsageLimit, AiUsageSnapshot, BTreeMap,
    CachedAiUsageFile, File, Instant, MAX_AI_RECORDS, MAX_OUTPUT, Mode, OFlags, OmarchySnapshot,
    Timestamp, Value, casefold, fs,
};

impl OmarchySnapshot {
    pub(crate) fn ai_usage_agents(&self) -> Vec<AiUsageAgent> {
        let now = Instant::now();
        let Ok(mut cache) = self.ai_usage.lock() else {
            return Vec::new();
        };
        if cache
            .checked_at
            .is_some_and(|at| now.duration_since(at) < AI_USAGE_INTERVAL)
        {
            return cached_ai_agents(&cache);
        }
        let directory = self.state_root.join("omarchy/agents/usage");
        let mut paths = fs::read_dir(directory)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                (path.extension().and_then(|value| value.to_str()) == Some("json")).then_some(path)
            })
            .collect::<Vec<_>>();
        paths.sort();
        paths.truncate(MAX_AI_RECORDS);
        let mut files = BTreeMap::new();
        for path in paths {
            let mut file = rustix::fs::open(
                &path,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .ok()
            .map(File::from);
            let metadata = file.as_ref().and_then(|value| value.metadata().ok());
            let modified = metadata.as_ref().and_then(|value| value.modified().ok());
            let unchanged = cache
                .files
                .get(&path)
                .is_some_and(|known| known.modified == modified);
            let record = if unchanged {
                cache
                    .files
                    .get(&path)
                    // clone: the rebuilt cache owns the unchanged admitted record.
                    .and_then(|known| known.record.clone())
            } else {
                metadata
                    .filter(|value| value.is_file() && value.len() <= MAX_OUTPUT as u64)
                    .and_then(|_| {
                        let mut bytes = Vec::new();
                        file.as_mut()?
                            .take((MAX_OUTPUT + 1) as u64)
                            .read_to_end(&mut bytes)
                            .ok()?;
                        (bytes.len() <= MAX_OUTPUT).then_some(bytes)
                    })
                    .and_then(|bytes| {
                        parse_ai_usage_record(
                            &bytes,
                            path.file_stem().and_then(|value| value.to_str()),
                        )
                    })
            };
            files.insert(path, CachedAiUsageFile { modified, record });
        }
        cache.checked_at = Some(now);
        cache.files = files;
        cached_ai_agents(&cache)
    }

    pub(super) fn ai_usage_snapshot(&self) -> AiUsageSnapshot {
        AiUsageSnapshot {
            agents: self.ai_usage_agents(),
            observed_at_unix: time::OffsetDateTime::now_utc().unix_timestamp(),
        }
    }
}

pub(super) fn cached_ai_agents(cache: &AiUsageCache) -> Vec<AiUsageAgent> {
    let mut by_id = BTreeMap::<String, AiUsageAgent>::new();
    for agent in cache
        .files
        .values()
        // clone: the neutral snapshot owns records independently of the file cache.
        .filter_map(|file| file.record.clone())
    {
        let replace = by_id
            .get(&agent.id)
            .is_none_or(|known| agent.updated_at_unix > known.updated_at_unix);
        if replace {
            // clone: the map key must remain available after the record is moved into the map.
            by_id.insert(agent.id.clone(), agent);
        }
    }
    let mut agents = by_id.into_values().collect::<Vec<_>>();
    agents.sort_by(|left, right| {
        casefold(&left.name)
            .cmp(&casefold(&right.name))
            .then_with(|| left.id.cmp(&right.id))
    });
    agents
}

pub(super) fn parse_ai_usage_record(
    bytes: &[u8],
    fallback_id: Option<&str>,
) -> Option<AiUsageAgent> {
    let raw: Value = serde_json::from_slice(bytes).ok()?;
    let raw = raw.as_object()?;
    if raw.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || raw.get("ready").and_then(Value::as_bool) == Some(false)
    {
        return None;
    }
    let id = raw
        .get("id")
        .and_then(Value::as_str)
        .and_then(normalise_external_text)
        .filter(|value| !value.is_empty())
        .or_else(|| fallback_id.and_then(normalise_external_text))?;
    if id.is_empty() {
        return None;
    }
    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .and_then(normalise_external_text)
        .filter(|value| !value.is_empty())
        // clone: the fallback name and record identity are independently owned fields.
        .unwrap_or_else(|| id.clone());
    let updated_at_unix = raw
        .get("updatedAt")
        .and_then(Value::as_str)
        .and_then(|value| Timestamp::parse(value).ok())
        .map_or(0, |value| value.as_datetime().unix_timestamp());
    let signed_out = raw
        .get("usageStatusText")
        .and_then(Value::as_str)
        .is_some_and(|value| value.trim() == "Sign-in expired");
    let limits = raw
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(128)
        .filter_map(|limit| {
            let limit = limit.as_object()?;
            let label = limit
                .get("label")
                .and_then(Value::as_str)
                .and_then(normalise_external_text)
                .filter(|value| !value.is_empty())?;
            let percent = limit
                .get("percent")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let resets_at_unix = limit
                .get("resetsAt")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .and_then(|value| Timestamp::parse(value).ok())
                .map(|value| value.as_datetime().unix_timestamp());
            Some(AiUsageLimit {
                label,
                percent,
                resets_at_unix,
            })
        })
        .collect();
    Some(AiUsageAgent {
        id,
        name,
        updated_at_unix,
        signed_out,
        limits,
        today_total_tokens: raw
            .get("todayTotalTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        today_prompts: raw.get("todayPrompts").and_then(Value::as_u64).unwrap_or(0),
        today_sessions: raw
            .get("todaySessions")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

fn normalise_external_text(value: &str) -> Option<String> {
    crate::external_text::normalise_external::<255>(value, "")
        .map(|value| value.as_str().to_owned())
}
