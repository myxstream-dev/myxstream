//! URL authority admission and path normalisation.

use std::{
    net::Ipv6Addr,
    path::{Component, Path},
    str::FromStr,
};

use super::{Error, validation};

pub(super) fn validate_web_address(value: &str) -> Result<(), Error> {
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err(validation(
            "URL must be an HTTP(S) address without credentials",
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.chars().any(nfkc_introduces_authority_delimiter) {
        return Err(validation("URL is invalid"));
    }
    let bracket_host = parse_bracket_host(authority)?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        || value.chars().any(|character| character < ' ')
        || authority.contains('@')
    {
        return Err(validation(
            "URL must be an HTTP(S) address without credentials",
        ));
    }
    let host = bracket_host.unwrap_or_else(|| authority.split(':').next().unwrap_or_default());
    if host.is_empty() {
        return Err(validation(
            "URL must be an HTTP(S) address without credentials",
        ));
    }
    Ok(())
}

fn parse_bracket_host(authority: &str) -> Result<Option<&str>, Error> {
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, value)| value);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, suffix) = bracketed
            .split_once(']')
            .ok_or_else(|| validation("URL is invalid"))?;
        if !suffix.is_empty() && !suffix.starts_with(':') || !valid_bracket_host(host) {
            return Err(validation("URL is invalid"));
        }
        Ok(Some(host))
    } else if host_port.contains(['[', ']']) {
        Err(validation("URL is invalid"))
    } else {
        Ok(None)
    }
}

fn valid_bracket_host(host: &str) -> bool {
    Ipv6Addr::from_str(host).is_ok()
        || host.split_once('%').is_some_and(|(address, scope)| {
            Ipv6Addr::from_str(address).is_ok() && !scope.is_empty() && !scope.contains('%')
        })
        || host
            .strip_prefix(['v', 'V'])
            .and_then(|value| value.split_once('.'))
            .is_some_and(|(version, address)| {
                !version.is_empty()
                    && version.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !address.is_empty()
            })
}

// A netloc code point is rejected when its NFKC form introduces a
// structural URL delimiter. This is the complete nonidentity scalar set
// for '/', '?', '#', '@' and ':' under Unicode 16.0.
const fn nfkc_introduces_authority_delimiter(character: char) -> bool {
    matches!(
        character,
        '\u{2047}'
            | '\u{2048}'
            | '\u{2049}'
            | '\u{2100}'
            | '\u{2101}'
            | '\u{2105}'
            | '\u{2106}'
            | '\u{2a74}'
            | '\u{fe13}'
            | '\u{fe16}'
            | '\u{fe55}'
            | '\u{fe56}'
            | '\u{fe5f}'
            | '\u{fe6b}'
            | '\u{ff03}'
            | '\u{ff0f}'
            | '\u{ff1a}'
            | '\u{ff1f}'
            | '\u{ff20}'
    )
}

pub(super) fn absolute_path(value: &str) -> bool {
    Path::new(value).is_absolute()
}

pub(super) fn normalise_open_path(value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    if absolute_path(value) {
        return Some(normalise_path(value));
    }
    if value == "~" {
        return Some(String::from("~"));
    }
    let relative = value.strip_prefix("~/")?;
    let mut parts = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(format!("~/{}", parts.join("/")))
}

fn normalise_path(value: &str) -> String {
    let root = if value.starts_with("//") && !value.starts_with("///") {
        "//"
    } else {
        "/"
    };
    let mut parts = Vec::new();
    for component in Path::new(value).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    format!("{root}{}", parts.join("/"))
}
