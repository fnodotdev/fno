//! Device-side paired hosts. Keys stay in a private file shared by app windows.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::channel::KEY_LEN;
use super::pairing::{read_private, write_private, PairError};

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn remote_hosts_private_and_preserve_other_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.json");
        let first = HostStore::new(path.clone());
        let second = HostStore::new(path.clone());
        let host = |name: &str| PairedHost {
            name: name.into(),
            host: name.into(),
            port: 443,
            path: "/gateway".into(),
            gateway_public: [1; KEY_LEN],
            device_private: [2; KEY_LEN],
            session: "default".into(),
            paired_at: 1,
        };
        first.upsert(host("one")).unwrap();
        second.upsert(host("two")).unwrap();
        assert_eq!(first.load().unwrap().len(), 2);
        second.upsert(host("gone")).unwrap();
        first.remove("gone").unwrap();
        let kept: Vec<String> = second.load().unwrap().into_iter().map(|h| h.name).collect();
        assert_eq!(kept, ["one", "two"]);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            matches!(first.load(), Err(PairError::LooseFile(p)) if p == path.display().to_string())
        );
        assert!(first.upsert(host("three")).is_err());
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PairedHost {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub gateway_public: [u8; KEY_LEN],
    pub device_private: [u8; KEY_LEN],
    pub session: String,
    pub paired_at: u64,
}

pub struct HostStore {
    path: PathBuf,
}

impl HostStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<PairedHost>, PairError> {
        match read_private(&self.path)? {
            None => Ok(Vec::new()),
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| PairError::Corrupt {
                path: self.path.display().to_string(),
                detail: "invalid paired hosts file".into(),
            }),
        }
    }

    pub fn upsert(&self, host: PairedHost) -> Result<(), PairError> {
        self.change(|hosts| {
            if let Some(old) = hosts.iter_mut().find(|old| old.name == host.name) {
                *old = host;
            } else {
                hosts.push(host);
            }
        })
    }

    /// Forget one host. Its device key lives only in this record.
    pub fn remove(&self, name: &str) -> Result<(), PairError> {
        self.change(|hosts| hosts.retain(|host| host.name != name))
    }

    /// Read, edit and rewrite the list under the file lock.
    fn change(&self, edit: impl FnOnce(&mut Vec<PairedHost>)) -> Result<(), PairError> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        let io_error = |source| PairError::Io {
            path: self.path.display().to_string(),
            source,
        };
        std::fs::create_dir_all(dir).map_err(io_error)?;
        let lock_path = self.path.with_extension("json.lock");
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(io_error)?;
        crate::paths::set_file_mode_0600(&lock_path).map_err(io_error)?;
        lock.lock().map_err(io_error)?;
        let mut hosts = self.load()?;
        edit(&mut hosts);
        let bytes = serde_json::to_vec(&hosts).map_err(|_| PairError::Corrupt {
            path: self.path.display().to_string(),
            detail: "cannot encode paired hosts".into(),
        })?;
        write_private(&self.path, &bytes)
    }
}
