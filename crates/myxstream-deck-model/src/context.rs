//! Pure profile autoswitch validation and decisions.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::casefold::{casefold, trim_whitespace_and_information_separators};

const MAX_RULES: usize = 128;
const MAX_TEXT: usize = 256;
const MIN_PRIORITY: i32 = -10_000;
const MAX_PRIORITY: i32 = 10_000;
/// Canonical desktop application class reserved for myXstream itself.
pub const SELF_CLASS: &str = "app.myxstream";

/// One persisted autoswitch rule.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextRule {
    /// Stable rule id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Whether the rule participates.
    pub enabled: bool,
    /// Selection priority.
    pub priority: i32,
    /// Focused application class.
    pub application_class: String,
    /// Optional workspace restriction.
    pub workspace: Option<String>,
    /// Selected profile.
    pub profile_id: String,
}

/// Persisted context policy.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextPolicy {
    /// Whether automatic selection is enabled.
    pub enabled: bool,
    /// Fallback profile.
    pub default_profile_id: Option<String>,
    /// Retired field, always normalised to `None`.
    pub manual_profile_id: Option<String>,
    /// Ordered rules.
    pub rules: Vec<ContextRule>,
}

impl ContextPolicy {
    /// Validate exact policy bounds and references.
    ///
    /// # Errors
    ///
    /// Rejects malformed ids, text, priorities, duplicate rules, and missing profiles.
    pub fn validate(&self, profiles: &HashSet<String>) -> Result<(), Error> {
        self.validate_with(|id| profiles.contains(id))
    }

    fn validate_with(&self, has_profile: impl Fn(&str) -> bool) -> Result<(), Error> {
        if self.rules.len() > MAX_RULES {
            return Err(Error::Invalid("invalid context rules"));
        }
        for profile_id in [
            self.default_profile_id.as_ref(),
            self.manual_profile_id.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !has_profile(profile_id) {
                return Err(Error::Invalid(
                    "context policy refers to an unknown profile",
                ));
            }
        }
        let mut identities = HashSet::new();
        for rule in &self.rules {
            let rule_id = trim_whitespace_and_information_separators(&rule.id);
            if !safe_id(rule_id) {
                return Err(Error::Invalid("invalid context rule id"));
            }
            if !identities.insert(rule_id) {
                return Err(Error::Invalid("duplicate context rule id"));
            }
            if !valid_text(&rule.name)
                || !valid_text(&rule.application_class)
                || rule
                    .workspace
                    .as_deref()
                    .is_some_and(|value| !valid_text(value))
                || !(MIN_PRIORITY..=MAX_PRIORITY).contains(&rule.priority)
            {
                return Err(Error::Invalid("invalid context rule"));
            }
            if !has_profile(&rule.profile_id) {
                return Err(Error::Invalid("context rule refers to an unknown profile"));
            }
        }
        Ok(())
    }
}

/// One desktop context sample.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopContext {
    /// Whether the source is available.
    pub available: bool,
    /// Focused application class.
    #[serde(default)]
    pub application_class: String,
    /// Focused workspace.
    #[serde(default)]
    pub workspace: String,
    /// Context source name.
    pub source: String,
}

/// Autoswitch result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextDecision {
    /// Decision category.
    pub mode: String,
    /// Chosen profile, if any.
    pub effective_profile_id: Option<String>,
    /// Winning rule, if any.
    pub rule_id: Option<String>,
    /// Frozen user-facing reason.
    pub reason: String,
    /// Equal-priority conflicting rules.
    pub conflict_rule_ids: Vec<String>,
}

/// Decide the effective profile without mutating persisted state.
///
/// # Errors
///
/// Returns an error when `policy` is invalid for `profiles`.
pub fn decide<S: BuildHasher>(
    policy: &ContextPolicy,
    context: &DesktopContext,
    live_profile_id: Option<&str>,
    current_profile_id: Option<&str>,
    profiles: &HashMap<String, String, S>,
) -> Result<ContextDecision, Error> {
    policy.validate_with(|id| profiles.contains_key(id))?;
    let fallback = current_profile_id
        .filter(|id| profiles.contains_key(*id))
        .or(live_profile_id);
    if !policy.enabled {
        return Ok(decision(
            "disabled",
            live_profile_id,
            None,
            "Automatic profiles are disabled",
        ));
    }
    if !context.available {
        let chosen = live_profile_id
            .filter(|id| profiles.contains_key(*id))
            .or(fallback);
        return Ok(decision(
            "unavailable",
            chosen,
            None,
            "Desktop context is unavailable",
        ));
    }
    if same(&context.application_class, SELF_CLASS) {
        let chosen = live_profile_id
            .filter(|id| profiles.contains_key(*id))
            .or(policy.default_profile_id.as_deref())
            .or(fallback);
        return Ok(decision(
            "self",
            chosen,
            None,
            "myXstream is focused — showing the profile you chose",
        ));
    }
    let mut matches: Vec<&ContextRule> = policy
        .rules
        .iter()
        .filter(|rule| {
            rule.enabled
                && same(&rule.application_class, &context.application_class)
                && rule
                    .workspace
                    .as_deref()
                    .is_none_or(|workspace| same(workspace, &context.workspace))
        })
        .collect();
    if let Some(priority) = matches.iter().map(|rule| rule.priority).max() {
        matches.retain(|rule| rule.priority == priority);
        let targets: HashSet<&str> = matches
            .iter()
            .map(|rule| rule.profile_id.as_str())
            .collect();
        if targets.len() > 1 {
            let mut conflict_rule_ids: Vec<String> = matches
                .iter()
                // clone: the decision owns persisted rule ids.
                .map(|rule| rule.id.clone())
                .collect();
            conflict_rule_ids.sort();
            return Ok(ContextDecision {
                mode: String::from("conflict"),
                effective_profile_id: fallback.map(str::to_owned),
                rule_id: None,
                reason: String::from("Equal-priority rules select different profiles"),
                conflict_rule_ids,
            });
        }
        matches.sort_by(|left, right| left.id.cmp(&right.id));
        if let Some(winner) = matches.first() {
            return Ok(decision(
                "rule",
                Some(&winner.profile_id),
                Some(&winner.id),
                &format!("{} matched", winner.name),
            ));
        }
    }
    Ok(decision(
        "default",
        policy.default_profile_id.as_deref().or(live_profile_id),
        None,
        "No context rule matched",
    ))
}

fn decision(
    mode: &str,
    profile: Option<&str>,
    rule: Option<&str>,
    reason: &str,
) -> ContextDecision {
    ContextDecision {
        mode: mode.to_owned(),
        effective_profile_id: profile.map(str::to_owned),
        rule_id: rule.map(str::to_owned),
        reason: reason.to_owned(),
        conflict_rule_ids: Vec::new(),
    }
}

fn valid_text(value: &str) -> bool {
    let trimmed = trim_whitespace_and_information_separators(value);
    !trimmed.is_empty() && trimmed.chars().count() <= MAX_TEXT && !trimmed.contains('\0')
}

fn safe_id(value: &str) -> bool {
    valid_text(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn same(left: &str, right: &str) -> bool {
    casefold(trim_whitespace_and_information_separators(left))
        == casefold(trim_whitespace_and_information_separators(right))
}
