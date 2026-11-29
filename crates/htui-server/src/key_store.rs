//! Worker key storage (`0600` file, OS keyring, Linux `systemd-creds`, stdin) and enrolled box config (MOD-47 M1, `R-STO-1`).

use core::fmt;
use std::io::BufRead;
use std::path::Path;

use htui_core::model::{BoxId, TargetId};
use keyring::Entry;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// OS keyring service name shared with `htui-store`.
pub const WORKER_KEY_SERVICE: &str = "htui";

/// OS keyring user name for the revocable box-scoped worker key.
pub const WORKER_KEY_USER: &str = "worker-key";

/// Linux `$CREDENTIALS_DIRECTORY` credential name for encrypted worker keys (`LoadCredentialEncrypted=htui-worker-key:...`).
pub const WORKER_CREDENTIAL_NAME: &str = "htui-worker-key";

/// Non-secret metadata written locally for an enrolled box (`server_url`, `box_id`, `target_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolledBoxConfig {
    /// Control-plane base URL (`https://...` or loopback `http://...`).
    pub server_url: String,
    /// Server-minted `box.id`.
    pub box_id: BoxId,
    /// Bound `target.id`.
    pub target_id: TargetId,
}

impl EnrolledBoxConfig {
    /// Reads and parses an [`EnrolledBoxConfig`] TOML file.
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Io`] or [`KeyStoreError::Config`].
    pub fn load(path: &Path) -> Result<Self, KeyStoreError> {
        let raw = std::fs::read_to_string(path).map_err(|err| KeyStoreError::Io {
            path: path.display().to_string(),
            why: err.to_string(),
        })?;
        toml::from_str(&raw).map_err(|err| KeyStoreError::Config(err.to_string()))
    }

    /// Writes this config atomically to `path` via a random temp file in the parent directory
    /// (non-secret metadata only).
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Io`] or [`KeyStoreError::Config`].
    pub fn save(&self, path: &Path) -> Result<(), KeyStoreError> {
        let encoded =
            toml::to_string_pretty(self).map_err(|err| KeyStoreError::Config(err.to_string()))?;
        let parent = resolve_parent_dir(path);
        std::fs::create_dir_all(parent).map_err(|err| KeyStoreError::Io {
            path: parent.display().to_string(),
            why: err.to_string(),
        })?;
        atomic_write_new(path, parent, "enrolled.toml", encoded.as_bytes(), false)
    }
}

/// Sources consulted when resolving an enrolled worker's key.
#[derive(Default)]
pub struct WorkerKeySource<'a> {
    /// Optional explicit `--key-file` path (`0600` on Unix).
    pub key_file: Option<&'a Path>,
    /// Optional `$CREDENTIALS_DIRECTORY` path on Linux.
    pub credentials_dir: Option<&'a Path>,
    /// Optional stdin reader when `--key-stdin` is requested.
    pub stdin: Option<&'a mut dyn BufRead>,
}

impl fmt::Debug for WorkerKeySource<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerKeySource")
            .field("key_file", &self.key_file)
            .field("credentials_dir", &self.credentials_dir)
            .field("has_stdin", &self.stdin.is_some())
            .finish()
    }
}

/// Errors raised when reading or persisting a worker key or config.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyStoreError {
    /// Reading or writing a key/config file failed.
    #[error("I/O error on `{path}`: {why}")]
    Io {
        /// File or directory path.
        path: String,
        /// Underlying OS error string.
        why: String,
    },
    /// A `0600` key file has permissions accessible to group or others.
    #[error("refusing key file `{path}` with unsafe permissions {mode:04o} (expected 0600)")]
    UnsafePermissions {
        /// Key file path.
        path: String,
        /// Mode bits masked with `0o777`.
        mode: u32,
    },
    /// Key file or stdin was empty.
    #[error("worker key source `{0}` is empty")]
    Empty(&'static str),
    /// OS keyring operation failed.
    #[error("OS keyring error: {0}")]
    Keyring(String),
    /// No configured worker key source yielded a key.
    #[error(
        "no worker key found (checked key file, OS keyring ({keyring}), and systemd credentials)"
    )]
    NotFound {
        /// Reason the keyring lookup did not return a key.
        keyring: String,
    },
    /// TOML config serialization or parsing failed.
    #[error("invalid enrolled box config: {0}")]
    Config(String),
}

/// Persistence and resolution helpers for an enrolled worker's revocable key (`R-STO-1`).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerKeyStore;

impl WorkerKeyStore {
    /// Writes `key` to `path` with strict `0600` permissions on Unix (atomic rename in parent dir).
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Io`] or [`KeyStoreError::Empty`].
    pub fn save_key_file(path: &Path, key: &str) -> Result<(), KeyStoreError> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(KeyStoreError::Empty("key file"));
        }
        let parent = resolve_parent_dir(path);
        std::fs::create_dir_all(parent).map_err(|err| KeyStoreError::Io {
            path: parent.display().to_string(),
            why: err.to_string(),
        })?;
        let base = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("worker-key");
        atomic_write_new(path, parent, base, trimmed.as_bytes(), true)
    }

    /// Reads a worker key from `path`, checking metadata on the opened file descriptor before
    /// reading to avoid symlink/TOCTOU races and refusing group/world-readable modes on Unix.
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::UnsafePermissions`], [`KeyStoreError::Io`], or [`KeyStoreError::Empty`].
    pub fn load_key_file(path: &Path) -> Result<Zeroizing<String>, KeyStoreError> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(path).map_err(|err| KeyStoreError::Io {
            path: path.display().to_string(),
            why: err.to_string(),
        })?;
        let meta = file.metadata().map_err(|err| KeyStoreError::Io {
            path: path.display().to_string(),
            why: err.to_string(),
        })?;
        if !meta.is_file() {
            return Err(KeyStoreError::Io {
                path: path.display().to_string(),
                why: "key path is not a regular file".to_owned(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(KeyStoreError::UnsafePermissions {
                    path: path.display().to_string(),
                    mode,
                });
            }
        }
        let mut raw = Zeroizing::new(String::new());
        file.read_to_string(&mut raw)
            .map_err(|err| KeyStoreError::Io {
                path: path.display().to_string(),
                why: err.to_string(),
            })?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(KeyStoreError::Empty("key file"));
        }
        Ok(Zeroizing::new(trimmed.to_owned()))
    }

    /// Persists `key` in the OS keyring (`service = "htui"`, `user = "worker-key"`).
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Keyring`] or [`KeyStoreError::Empty`].
    pub fn save_keyring(key: &str) -> Result<(), KeyStoreError> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(KeyStoreError::Empty("keyring"));
        }
        let entry = Entry::new(WORKER_KEY_SERVICE, WORKER_KEY_USER)
            .map_err(|err| KeyStoreError::Keyring(err.to_string()))?;
        entry
            .set_password(trimmed)
            .map_err(|err| KeyStoreError::Keyring(err.to_string()))
    }

    /// Reads the worker key from the OS keyring, returning `Ok(None)` if absent.
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Keyring`] for backend errors other than missing entry.
    pub fn load_keyring() -> Result<Option<Zeroizing<String>>, KeyStoreError> {
        let entry = Entry::new(WORKER_KEY_SERVICE, WORKER_KEY_USER)
            .map_err(|err| KeyStoreError::Keyring(err.to_string()))?;
        match entry.get_password() {
            Ok(pw) => {
                let pw = Zeroizing::new(pw);
                let trimmed = pw.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Zeroizing::new(trimmed.to_owned())))
                }
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(KeyStoreError::Keyring(err.to_string())),
        }
    }

    /// Resolves a worker key across stdin, explicit `--key-file`, OS keyring, and `$CREDENTIALS_DIRECTORY`.
    ///
    /// # Errors
    ///
    /// [`KeyStoreError`] if a configured source fails or no source holds a key.
    pub fn resolve(source: WorkerKeySource<'_>) -> Result<Zeroizing<String>, KeyStoreError> {
        if let Some(stdin) = source.stdin {
            let mut line = Zeroizing::new(String::new());
            stdin
                .read_line(&mut line)
                .map_err(|err| KeyStoreError::Io {
                    path: "stdin".to_owned(),
                    why: err.to_string(),
                })?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return Err(KeyStoreError::Empty("stdin"));
            }
            return Ok(Zeroizing::new(trimmed.to_owned()));
        }

        if let Some(path) = source.key_file {
            return Self::load_key_file(path);
        }

        let keyring_status = match Self::load_keyring() {
            Ok(Some(key)) => return Ok(key),
            Ok(None) => "empty".to_owned(),
            Err(err) => err.to_string(),
        };

        #[cfg(target_os = "linux")]
        if let Some(dir) = source.credentials_dir
            && let Some(key) = Self::load_credentials_dir(dir)?
        {
            return Ok(key);
        }

        Err(KeyStoreError::NotFound {
            keyring: keyring_status,
        })
    }

    /// Reads the worker key from `$CREDENTIALS_DIRECTORY/htui-worker-key` on Linux if present and non-empty.
    ///
    /// # Errors
    ///
    /// [`KeyStoreError::Io`] on I/O errors other than `NotFound`.
    #[cfg(target_os = "linux")]
    pub fn load_credentials_dir(dir: &Path) -> Result<Option<Zeroizing<String>>, KeyStoreError> {
        let path = dir.join(WORKER_CREDENTIAL_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let text = Zeroizing::new(text);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Zeroizing::new(trimmed.to_owned())))
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(KeyStoreError::Io {
                path: path.display().to_string(),
                why: err.to_string(),
            }),
        }
    }
}

fn resolve_parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn atomic_write_new(
    dest: &Path,
    parent: &Path,
    label: &str,
    content: &[u8],
    secret_0600: bool,
) -> Result<(), KeyStoreError> {
    use std::io::Write as _;

    let mut rand_bytes = [0_u8; 8];
    getrandom::fill(&mut rand_bytes).map_err(|err| KeyStoreError::Io {
        path: dest.display().to_string(),
        why: err.to_string(),
    })?;
    let tmp = parent.join(format!(
        ".{label}.tmp.{}.{}",
        std::process::id(),
        hex::encode(rand_bytes)
    ));

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if secret_0600 {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let mut file = opts.open(&tmp).map_err(|err| KeyStoreError::Io {
        path: tmp.display().to_string(),
        why: err.to_string(),
    })?;

    let write_res: Result<(), KeyStoreError> = (|| {
        #[cfg(unix)]
        if secret_0600 {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|err| KeyStoreError::Io {
                    path: tmp.display().to_string(),
                    why: err.to_string(),
                })?;
        }
        file.write_all(content).map_err(|err| KeyStoreError::Io {
            path: tmp.display().to_string(),
            why: err.to_string(),
        })?;
        if secret_0600 {
            file.write_all(b"\n").map_err(|err| KeyStoreError::Io {
                path: tmp.display().to_string(),
                why: err.to_string(),
            })?;
        }
        file.sync_all().map_err(|err| KeyStoreError::Io {
            path: tmp.display().to_string(),
            why: err.to_string(),
        })?;
        Ok(())
    })();

    if let Err(err) = write_res {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);

    std::fs::rename(&tmp, dest).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        KeyStoreError::Io {
            path: dest.display().to_string(),
            why: err.to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn key_file_round_trips_and_enforces_0600_on_unix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("worker.key");
        WorkerKeyStore::save_key_file(&path, "htui_wk_testkey123").expect("save");
        let loaded = WorkerKeyStore::load_key_file(&path).expect("load");
        assert_eq!(&*loaded, "htui_wk_testkey123");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);

            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let err = WorkerKeyStore::load_key_file(&path).expect_err("0644 must be refused");
            assert!(matches!(
                err,
                KeyStoreError::UnsafePermissions { mode: 0o644, .. }
            ));
        }
    }

    #[test]
    fn resolve_reads_stdin_and_credentials_dir() {
        let mut cursor = Cursor::new(b"  htui_wk_from_stdin \n");
        let from_stdin = WorkerKeyStore::resolve(WorkerKeySource {
            stdin: Some(&mut cursor),
            ..Default::default()
        })
        .expect("stdin");
        assert_eq!(&*from_stdin, "htui_wk_from_stdin");

        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                WorkerKeyStore::load_credentials_dir(dir.path()).expect("missing cred is None"),
                None
            );
            std::fs::write(dir.path().join(WORKER_CREDENTIAL_NAME), "  htui_wk_cred \n")
                .expect("write cred");
            assert_eq!(
                WorkerKeyStore::load_credentials_dir(dir.path())
                    .expect("load cred")
                    .as_deref()
                    .map(String::as_str),
                Some("htui_wk_cred")
            );
        }

        assert_eq!(
            resolve_parent_dir(Path::new("enrolled.toml")),
            Path::new(".")
        );

        let cfg = EnrolledBoxConfig {
            server_url: "https://server.example:7433".to_owned(),
            box_id: BoxId::new(),
            target_id: TargetId::new(),
        };
        let cfg_path = dir.path().join("enrolled.toml");
        cfg.save(&cfg_path).expect("save config");
        assert_eq!(
            EnrolledBoxConfig::load(&cfg_path).expect("load config"),
            cfg
        );
    }
}
