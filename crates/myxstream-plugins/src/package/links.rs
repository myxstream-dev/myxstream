//! Lexical validation of archive links.

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::archive::{
    MAX_COMPONENT_BYTES, MAX_NAME_BYTES, MemberKind, PackageZip, copy_package_member,
    has_drive_prefix, package_reader, relative_path_text,
};
use super::unpack::{UnpackError, relative_member};

const MAX_LINKS: usize = 40;

pub(super) struct Links {
    targets: BTreeMap<String, Option<String>>,
}

impl Links {
    pub(super) fn read(archive: &mut PackageZip, root: &str) -> Result<Self, UnpackError> {
        let mut targets = BTreeMap::new();
        for (name, member) in archive.members.range(format!("{root}/")..) {
            let Some(relative) = relative_member(name, root) else {
                break;
            };
            if member.kind != MemberKind::Symlink {
                continue;
            }
            let target = if let Some(target) = &member.unix_link {
                lexical_target(relative, target)
            } else if usize::try_from(member.size).is_ok_and(|size| size <= MAX_NAME_BYTES) {
                let mut target = Vec::new();
                let reader = package_reader(&mut archive.zip, member)?;
                copy_package_member(reader, &mut target, member.size)?;
                lexical_target(relative, &target)
            } else {
                None
            };
            targets.insert(relative.to_owned(), target);
        }
        Ok(Self { targets })
    }

    pub(super) fn write(
        &self,
        root: &str,
        folder: &Path,
        skipped: &mut Vec<PathBuf>,
    ) -> Result<(), UnpackError> {
        // All file data, file modes and parent directories already exist.
        // Check against all records (including omitted ones) before linking.
        for (name, target) in &self.targets {
            if let Some(target) = target
                && self.resolve(name).is_some()
            {
                symlink(relative_link(name, target), folder.join(name))
                    .map_err(|error| super::unpack::staging_write_error(error.kind()))?;
            } else {
                skipped.push(Path::new(root).join(name));
            }
        }
        Ok(())
    }

    /// Resolves a relative path against the archive's link records alone.
    pub(super) fn resolve(&self, name: &str) -> Option<String> {
        let mut path = name.to_owned();
        for traversed in 0..=MAX_LINKS {
            // Archive admission precludes two link nodes along a single path.
            // Re-check the substituted path to cover directory links plus suffix.
            let next = path
                .match_indices('/')
                .map(|(index, _)| index)
                .chain(std::iter::once(path.len()))
                .find_map(|index| {
                    let prefix = path.get(..index)?;
                    let target = self.targets.get(prefix)?;
                    Some((
                        target.as_deref(),
                        path.get(index..)?.trim_start_matches('/'),
                    ))
                });
            match next {
                None => return Some(path),
                Some((Some(target), tail)) if traversed < MAX_LINKS => {
                    path = match (target.is_empty(), tail.is_empty()) {
                        (true, _) => tail.to_owned(),
                        (_, true) => target.to_owned(),
                        _ => format!("{target}/{tail}"),
                    };
                }
                _ => return None,
            }
        }
        None
    }
}

fn parent(name: &str) -> impl Iterator<Item = &str> {
    name.rsplit_once('/')
        .into_iter()
        .flat_map(|(path, _)| path.split('/'))
}

fn lexical_target(name: &str, payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    if text.is_empty() || !relative_path_text(text) {
        return None;
    }
    let mut path: Vec<_> = parent(name).collect();
    let mut parts = text
        .split(['/', '\\'])
        .filter(|part| !matches!(*part, "" | "."))
        .peekable();
    if parts.peek().is_some_and(|part| has_drive_prefix(part)) {
        return None;
    }
    for part in parts {
        if part == ".." {
            path.pop()?;
        } else if part.len() <= MAX_COMPONENT_BYTES {
            path.push(part);
        } else {
            return None;
        }
    }
    Some(path.join("/"))
}

fn relative_link(name: &str, target: &str) -> String {
    let mut from = parent(name).peekable();
    let mut to = target.split('/').filter(|part| !part.is_empty()).peekable();
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let rel = from.map(|_| "..").chain(to).collect::<Vec<_>>().join("/");
    if rel.is_empty() { ".".to_owned() } else { rel }
}

#[cfg(test)]
mod impl_tests;
