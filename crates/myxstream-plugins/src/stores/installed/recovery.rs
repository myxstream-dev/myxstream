//! Recover interrupted folder publication before reading installed manifests.

use super::*;

const STAGING_PREFIX: &str = ".plugin-stage-";
const PRIOR_ENTRY: &str = "previous.json";
const PRIOR_TREE: &str = "previous";
const REMOVAL_PREFIX: &str = ".removing-";

pub(super) fn scratch_name(nonce: &str) -> String {
    format!("{STAGING_PREFIX}{nonce}")
}

pub(super) fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) struct Interrupted {
    stage: PathBuf,
    entry: Entry,
}

impl Store {
    pub(super) fn removal_marker(&self, id: &PackageId) -> PathBuf {
        let stem = Digest::of(id.as_str().as_bytes());
        self.directory.join(format!("{REMOVAL_PREFIX}{stem}"))
    }

    pub(super) fn mark_removal(&self, id: &PackageId, stage: &Path) -> Result<(), Error> {
        // Make the rollback tree reachable before the index can commit.
        sync_directory(stage)?;
        sync_directory(&self.data)?;
        publish_recovery_copy(
            &self.data,
            &self.removal_marker(id),
            id.as_str().as_bytes(),
            INDEX_BYTES,
        )?;
        Ok(())
    }

    pub(super) fn recover_removals(&mut self) -> Result<(), Error> {
        for item in fs::read_dir(&self.directory)? {
            let item = item?;
            let name = item.file_name();
            if !name
                .as_encoded_bytes()
                .starts_with(REMOVAL_PREFIX.as_bytes())
            {
                continue;
            }
            let Some(stem) = name
                .to_str()
                .and_then(|name| name.strip_prefix(REMOVAL_PREFIX))
                .and_then(|stem| Digest::new(stem).ok())
            else {
                tracing::warn!("malformed plugin removal receipt retained");
                continue;
            };
            let marker = item.path();
            let bytes = match read_regular_file(&self.data, &marker, INDEX_BYTES) {
                Ok(bytes) => bytes,
                Err(error) => {
                    tracing::warn!(%stem, %error, "unreadable plugin removal receipt retained");
                    continue;
                }
            };
            let Some(id) = bytes
                .as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|id| PackageId::new(id).ok())
                .filter(|id| Digest::of(id.as_str().as_bytes()) == stem)
            else {
                tracing::warn!(%stem, "malformed plugin removal receipt retained");
                continue;
            };
            if self.entries.contains_key(&id) {
                if let Err(error) = remove_recovery_file(&self.data, &marker) {
                    tracing::warn!(plugin = %id, %error, "obsolete plugin removal receipt retained");
                }
            } else {
                self.removals.insert(id, None);
            }
        }
        Ok(())
    }

    pub(super) fn sweep_staging(&self) -> Result<Vec<Interrupted>, Error> {
        let mut pending = Vec::new();
        for item in fs::read_dir(&self.data)? {
            let item = item?;
            if !item
                .file_name()
                .as_encoded_bytes()
                .starts_with(STAGING_PREFIX.as_bytes())
            {
                continue;
            }
            let stage = item.path();
            if item.file_type()?.is_dir()
                && let Some(entry) = self.read_journal(&stage)?
            {
                pending.push(Interrupted { stage, entry });
            } else if let Err(error) = remove_path(&stage) {
                tracing::warn!(%error, "obsolete plugin staging directory retained");
            }
        }
        Ok(pending)
    }

    pub(super) fn recover(&self, pending: Vec<Interrupted>) -> Result<(), Error> {
        for Interrupted { stage, entry } in pending {
            if self.entries.get(&entry.id) == Some(&entry) {
                let destination = self.folder(&entry.id);
                remove_path(&destination)?;
                move_folder(&stage.join(PRIOR_TREE), &destination)?;
            }
            if let Err(error) = remove_path(&stage) {
                tracing::warn!(plugin = %entry.id, %error, "obsolete plugin staging directory retained");
            }
        }
        Ok(())
    }

    pub(super) fn sweep_orphans(&self) -> Result<(), Error> {
        let suffix = crate::package::archive::ROOT_SUFFIX;
        for item in fs::read_dir(&self.directory)? {
            let item = item?;
            let name = item.file_name();
            if !name.as_encoded_bytes().ends_with(suffix.as_bytes()) {
                continue;
            }
            let indexed = name
                .to_str()
                .and_then(|name| name.strip_suffix(suffix))
                .and_then(|id| PackageId::new(id).ok())
                .is_some_and(|id| self.entries.contains_key(&id));
            if !indexed {
                remove_path(&item.path())?;
            }
        }
        Ok(())
    }

    fn read_journal(&self, stage: &Path) -> Result<Option<Entry>, Error> {
        let prior = stage.join(PRIOR_TREE);
        match fs::symlink_metadata(&prior) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let journal = stage.join(PRIOR_ENTRY);
        match fs::symlink_metadata(&journal) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let bytes = read_regular_file(&self.data, &journal, INDEX_BYTES)?.ok_or(Error::Metadata)?;
        let document = serde_json::from_slice(&bytes).map_err(|_| Error::Metadata)?;
        Entry::decode(&document).map(Some).ok_or(Error::Metadata)
    }

    pub(super) fn park_previous(
        &self,
        stage: &Path,
        destination: &Path,
        entry: &Entry,
    ) -> Result<PathBuf, Error> {
        let bytes = serde_json::to_vec(&entry.encode()).map_err(|_| Error::Metadata)?;
        publish_recovery_copy(&self.data, &stage.join(PRIOR_ENTRY), &bytes, INDEX_BYTES)?;
        let prior = stage.join(PRIOR_TREE);
        move_folder(destination, &prior)?;
        Ok(prior)
    }
}

pub(super) fn move_folder(from: &Path, to: &Path) -> io::Result<()> {
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
}
