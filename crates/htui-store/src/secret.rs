//! The Postgres DSN in the OS keyring (plan D7, blueprint C.3), and the sources a headless worker
//! may fall back to (MOD-41 PRD D3, plan D14).
//!
//! One entry, `("htui", "postgres-dsn")`, written by `htui --set-dsn` and removed by
//! `htui --clear-dsn`. The TUI reads the DSN from here and **nowhere else**. `htui worker` reads
//! it from exactly three sources, through [`headless_dsn`]: with `--dsn-stdin`, one line from
//! stdin and nothing else; otherwise the keyring; otherwise, on Linux, the systemd credential
//! `$CREDENTIALS_DIRECTORY/htui-dsn` ([`CREDENTIAL_NAME`]), which `systemd-creds` keeps encrypted
//! at rest and shows to the unit alone. **Never argv, the environment or a plain file**
//! (`R-STO-1` as amended): there is no env-var fallback, so a DSN never appears in `argv`, in a
//! shell history or in a dotfile. `CREDENTIALS_DIRECTORY` names a directory, not the secret.
//! `HTUI_TEST_DATABASE_URL` is read by the integration-test harness only, never by this crate at
//! run time.
//!
//! TLS is whatever the DSN's `sslmode=` says; `PgConnectOptions::from_str` handles it (`R-STO-2`).
//!
//! Under `--cfg feature = "test-support"` — which the binary never enables — the three functions
//! consult `FAKE` first, so a test can round-trip a DSN without touching the developer's OS
//! store. Nothing installs it but `crate::testkit::mock_keyring`; with it uninstalled the
//! production path below is what runs, unchanged (blueprint flag L, ruling §0.3).
//!
//! The module also holds the Infisical base URL and machine identity (MOD-10 D7): four entries
//! under [`SERVICE`], [`INFISICAL_URL_USER`] (`infisical-url`), [`INFISICAL_CLIENT_ID_USER`]
//! (`infisical-client-id`), [`INFISICAL_CLIENT_SECRET_USER`] (`infisical-client-secret`) and
//! [`INFISICAL_WRITE_MARK_USER`] (`infisical-write-mark`), a random value every Settings write
//! replaces so another htui process sees the write (MOD-90 D1). A half-stored identity is an
//! error, not `None`, and [`set_machine_identity`] never leaves one behind. The `test-support`
//! fake honours its `refuse_store` switch for these entries and the component passwords only.
//!
//! Component passwords (MOD-117 M3 D5): one entry per keyring-homed component instance, user
//! `component-password/<workspace uuid>/<service>` ([`component_password_user`]) under
//! [`SERVICE`], read and written by [`get_component_password`] and [`set_component_password`].
//! The user is built from ids and frozen service names, never slugs, so it is stable across
//! renames. Nothing clears one: a removed component's volume keeps its old password.
//!
//! The Qdrant API key (MOD-158 D4) is read through [`qdrant_api_key`]: `HTUI_QDRANT_API_KEY` when
//! set (development/CI; [`QdrantEnv`], removed from every agent and shell spawn, `R-SEC-2`), else
//! the keyring entry `qdrant-key`, else, for `htui worker`, its `--qdrant-key-stdin` line or the
//! credential `htui-qdrant-key` ([`QDRANT_KEY_CREDENTIAL`]). Unlike the DSN, no key anywhere is
//! not an error. The keyring `qdrant-url` entry is retired: it is read only to offer it once as the
//! database-wide setting (D10).

use htui_core::model::WorkspaceId;
use htui_core::secret::MachineIdentity;
use htui_core::store::{Result, StoreError};
use keyring::{Entry, Error as KeyringError};
use zeroize::Zeroizing;

/// Keyring service name of the DSN entry.
pub const SERVICE: &str = "htui";

/// Keyring user name of the DSN entry.
pub const USER: &str = "postgres-dsn";

/// Keyring user name of the **retired** per-box Qdrant URL (MOD-158 D10). The URL is the
/// database-wide `qdrant_url` setting now; this entry is read only to offer it once as that setting,
/// and removed when the offer is taken or discarded.
pub const QDRANT_URL_USER: &str = "qdrant-url";
/// The OS keyring username used to store the Qdrant API key.
pub const QDRANT_KEY_USER: &str = "qdrant-key";
/// Keyring user name of the Infisical base URL (MOD-10 D7).
pub const INFISICAL_URL_USER: &str = "infisical-url";
/// Keyring user name of the Infisical machine identity's client ID (MOD-10 D7, ANA-7 §3.3).
pub const INFISICAL_CLIENT_ID_USER: &str = "infisical-client-id";
/// Keyring user name of the Infisical machine identity's client secret (MOD-10 D7, ANA-7 §3.3).
pub const INFISICAL_CLIENT_SECRET_USER: &str = "infisical-client-secret";
/// Keyring user name of the Infisical write mark (MOD-90 D1): a UUIDv7 replaced by every
/// Settings > Secrets URL or identity write or clear, so another process sees the write.
pub const INFISICAL_WRITE_MARK_USER: &str = "infisical-write-mark";

/// What an installed stand-in answers with (D18, flag L).
///
/// Two shapes because a keyring has two failure modes and they are **not** the same state: an
/// entry that is not there, and a store that cannot be opened at all. A box with a session bus
/// and no unlocked collection — a minimal window manager, a container, most CI images — is the
/// second, and the whole of this fix is that the two never collapse into each other.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Default)]
pub(crate) struct FakeSlots {
    pub pg: Option<String>,
    pub qdrant_url: Option<String>,
    pub qdrant_key: Option<String>,
    pub infisical_url: Option<String>,
    pub infisical_client_id: Option<String>,
    pub infisical_client_secret: Option<String>,
    pub infisical_write_mark: Option<String>,
    /// MOD-117 M3 T2b: the component passwords, keyed by [`component_password_user`].
    pub component_passwords: std::collections::BTreeMap<String, String>,
    /// MOD-10 T2: the user name whose **store** fails, as `Fake::Broken` would fail it. Every
    /// other call still answers. Honoured by the Infisical slots and the component passwords
    /// (MOD-117 M3 T2b) only. `Fake::Broken` cannot test "the second write fails" because it
    /// fails the first one too.
    pub refuse_store: Option<String>,
}

#[cfg(feature = "test-support")]
#[derive(Debug, Clone)]
pub(crate) enum Fake {
    /// A readable keyring holding DSNs, or holding nothing.
    Slot(FakeSlots),
    /// A keyring that answers nothing at all: every call fails with this sentence, wrapped in
    /// [`backend`]'s shape so a test sees exactly what the platform path would produce.
    Broken(String),
}

/// A process-wide stand-in for the keyring, for tests that must round-trip a DSN (D18, flag L).
///
/// `keyring::mock` keeps the secret **in the entry** and this module opens a fresh [`Slot`] per
/// call (see [`Slot`]'s own note), so the crate's mock cannot see a [`set_dsn`] from a later
/// [`get_dsn`]. Outer `None`: not installed, the real keyring answers — which is the only state a
/// binary can ever be in, because the binary does not enable `test-support` and nothing but
/// `crate::testkit::mock_keyring` and `crate::testkit::mock_keyring_broken` write this.
/// `Some(fake)`: every call is answered by [`Fake`] and no OS store is opened.
#[cfg(feature = "test-support")]
pub(crate) static FAKE: std::sync::Mutex<Option<Fake>> = std::sync::Mutex::new(None);

/// How many times [`get_dsn`] has been answered by an installed [`Fake`].
///
/// Only an installed fake counts, and a fake is only installed under the `KEYRING` lock that
/// `crate::testkit::mock_keyring` takes, so a case holding that guard sees no other case's reads.
/// It is how a test proves the keyring was **not read** — `--dsn-stdin` must never open it, since
/// on a headless host the real one may block on a secret-service prompt — rather than merely that
/// its answer lost.
#[cfg(feature = "test-support")]
pub(crate) static FAKE_DSN_READS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The fake slot, poison-tolerant: a test that panicked mid-assertion must not poison every later
/// one.
#[cfg(feature = "test-support")]
pub(crate) fn fake() -> std::sync::MutexGuard<'static, Option<Fake>> {
    FAKE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The error an installed [`Fake::Broken`] answers `verb` with.
#[cfg(feature = "test-support")]
fn fake_failure(verb: &str, user: &str, why: &str) -> StoreError {
    backend(verb, &format!("{}/{}", SERVICE, user), &why)
}

/// The stored DSN, or `None` when nothing is stored.
///
/// A first launch has no DSN yet, so `keyring::Error::NoEntry` is `Ok(None)` rather than an error;
/// so is an entry holding only whitespace, which is what a mis-typed `--set-dsn` leaves behind.
///
/// Every **other** keyring failure stays an `Err`, and deliberately: a keyring that cannot be read
/// is not a keyring with nothing in it. Telling a user whose collection is merely locked that they
/// have no DSN would invite them to retype a credential into a store that cannot hold it. The
/// callers decide what to do with the distinction — [`crate::connect::start`] starts offline over
/// it rather than refusing to launch — but they are never handed a `None` that means "unknown".
///
/// # Errors
///
/// [`StoreError::Backend`] for every other keyring failure — a locked keychain, a missing secret
/// service, a platform that has none.
pub fn get_dsn() -> Result<Option<String>> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &*fake() {
        FAKE_DSN_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return match fake {
            Fake::Slot(slots) => Ok(slots.pg.clone().filter(|dsn| !dsn.trim().is_empty())),
            Fake::Broken(why) => Err(fake_failure("read", USER, why)),
        };
    }
    Slot::open(SERVICE, USER)?.get()
}

/// Stores the DSN, replacing whatever was there.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the write.
pub fn set_dsn(dsn: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.pg = Some(dsn.to_owned());
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("store", USER, why)),
        };
    }
    Slot::open(SERVICE, USER)?.set(dsn)
}

/// Removes the entry. A missing entry is `Ok(())`.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the delete.
pub fn clear_dsn() -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.pg = None;
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("remove", USER, why)),
        };
    }
    Slot::open(SERVICE, USER)?.clear()
}

/// The systemd credential name `htui worker` reads (`LoadCredentialEncrypted=htui-dsn:…`).
pub const CREDENTIAL_NAME: &str = "htui-dsn";

/// Where `htui worker` may read its DSN (PRD D3, plan D14).
pub struct DsnSources<'a> {
    /// `Some` exactly when `--dsn-stdin` was given: one line from it, and no other source.
    pub stdin: Option<&'a mut dyn std::io::BufRead>,
    /// `$CREDENTIALS_DIRECTORY` as the caller read it (a directory, not the secret; passed in so
    /// tests need no `set_var`). Read on Linux only.
    pub credentials_dir: Option<&'a std::path::Path>,
}

impl core::fmt::Debug for DsnSources<'_> {
    /// Whether stdin is a source, never what it holds.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DsnSources")
            .field("stdin", &self.stdin.is_some())
            .field("credentials_dir", &self.credentials_dir)
            .finish()
    }
}

/// Why no DSN was found. No variant carries the DSN.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DsnSourceError {
    /// `--dsn-stdin` read a blank line or end of input.
    #[error("no DSN on stdin; nothing was read")]
    EmptyStdin,
    /// Stdin failed.
    #[error("stdin could not be read: {0}")]
    Stdin(String),
    /// The credential exists and could not be read.
    #[error("the systemd credential {path} could not be read: {why}")]
    Credential {
        /// Its path.
        path: String,
        /// The OS error.
        why: String,
    },
    /// No source had one.
    #[error(
        "no Postgres DSN: the OS keyring has none ({keyring}), and there is no \
         $CREDENTIALS_DIRECTORY/htui-dsn; run `htui --set-dsn`, provision the systemd \
         credential, or pass `--dsn-stdin`"
    )]
    NoSource {
        /// What the keyring answered: "empty" or its error.
        keyring: String,
    },
}

/// One DSN line, trimmed, in a buffer wiped when dropped; `None` for a blank line or end of
/// input. `htui --set-dsn` and `htui worker --dsn-stdin` share it.
///
/// The read buffer starts at 4 KiB, so a line shorter than that is never reallocated, which would
/// leave an unwiped copy behind (MOD-41 review R-5). This covers the copy htui reads, wiped once
/// the connection is open; the Postgres driver keeps the password in memory for the life of the
/// process so it can reconnect.
///
/// # Errors
///
/// Whatever `reader` fails with.
pub fn read_dsn_line(
    reader: &mut dyn std::io::BufRead,
) -> std::io::Result<Option<Zeroizing<String>>> {
    let mut line = Zeroizing::new(String::with_capacity(4096));
    reader.read_line(&mut line)?;
    let dsn = line.trim();
    Ok((!dsn.is_empty()).then(|| Zeroizing::new(dsn.to_owned())))
}

/// `htui worker`'s DSN (PRD D3): `--dsn-stdin` alone when given; else the keyring (an `Err` is
/// "no keyring", not a failure); else, on Linux, `credentials_dir/htui-dsn`.
///
/// # Errors
///
/// [`DsnSourceError`]; never the DSN.
pub fn headless_dsn(
    sources: DsnSources<'_>,
) -> core::result::Result<Zeroizing<String>, DsnSourceError> {
    if let Some(stdin) = sources.stdin {
        return read_dsn_line(stdin)
            .map_err(|err| DsnSourceError::Stdin(err.to_string()))?
            .ok_or(DsnSourceError::EmptyStdin);
    }
    // `get_dsn` answers a plain `String`: wrapped at once.
    let keyring = match get_dsn() {
        Ok(Some(dsn)) => return Ok(Zeroizing::new(dsn)),
        Ok(None) => "empty".to_owned(),
        Err(err) => err.to_string(),
    };
    #[cfg(target_os = "linux")]
    if let Some(dir) = sources.credentials_dir {
        let path = dir.join(CREDENTIAL_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let text = Zeroizing::new(text);
                let dsn = text.trim();
                if !dsn.is_empty() {
                    return Ok(Zeroizing::new(dsn.to_owned()));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(DsnSourceError::Credential {
                    path: path.display().to_string(),
                    why: err.to_string(),
                });
            }
        }
    }
    Err(DsnSourceError::NoSource { keyring })
}

/// MOD-158 D4, D11: the systemd credential name of the Qdrant API key
/// (`LoadCredentialEncrypted=htui-qdrant-key:…`), read by `htui worker` beside [`CREDENTIAL_NAME`].
pub const QDRANT_KEY_CREDENTIAL: &str = "htui-qdrant-key";

/// MOD-158 D3, D4: the two development/CI variables, `HTUI_QDRANT_URL` and `HTUI_QDRANT_API_KEY`
/// ([`htui_core::secret::QDRANT_URL_ENV`], [`htui_core::secret::QDRANT_KEY_ENV`]), as this process
/// read them. Blank reads as unset; a value is trimmed. `Debug` never prints the key.
///
/// [`from_process`](Self::from_process) is for production entry points only: a test builds this
/// with [`new`](Self::new) or as a literal, because a sandbox's environment may carry
/// `HTUI_QDRANT_URL` and a test must behave the same there and on the host (blueprint P-13).
#[derive(Clone, Default)]
pub struct QdrantEnv {
    /// `HTUI_QDRANT_URL`, unvalidated (the resolver parses it, and an invalid one is an error).
    pub url: Option<String>,
    /// `HTUI_QDRANT_API_KEY`, in memory wiped when dropped.
    pub api_key: Option<Zeroizing<String>>,
}

impl QdrantEnv {
    /// The two values as given; blank is unset and a value is trimmed.
    #[must_use]
    pub fn new(url: Option<String>, api_key: Option<String>) -> Self {
        // Wrapped at once, so the untrimmed copy is wiped too.
        let api_key = api_key.map(Zeroizing::new);
        Self {
            url: url.and_then(|url| non_blank(&url).map(str::to_owned)),
            api_key: api_key
                .as_deref()
                .and_then(|key| non_blank(key))
                .map(|key| Zeroizing::new(key.to_owned())),
        }
    }

    /// Reads `HTUI_QDRANT_URL` and `HTUI_QDRANT_API_KEY` from this process's environment
    /// (`std::env::var`, no `unsafe`; a value that is not UTF-8 is unset). Production entry points
    /// only (blueprint P-13).
    #[must_use]
    pub fn from_process() -> Self {
        Self::new(
            std::env::var(htui_core::secret::QDRANT_URL_ENV).ok(),
            std::env::var(htui_core::secret::QDRANT_KEY_ENV).ok(),
        )
    }
}

impl core::fmt::Debug for QdrantEnv {
    /// The URL (no secret) and whether a key is set, never the key.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("QdrantEnv")
            .field("url", &self.url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// `text` trimmed, or `None` when that leaves nothing.
fn non_blank(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty()).then_some(text)
}

/// MOD-158 D4: which process asks for the Qdrant API key, which decides the sources after the
/// environment variable.
#[derive(Clone, Copy)]
pub enum KeyHost<'a> {
    /// The TUI and the CLI verbs: this box's keyring, read per request, so a key stored in
    /// Settings applies to the next search; a keyring failure is an error.
    Interactive,
    /// `htui worker`: its `--qdrant-key-stdin` line and nothing else when given (a blank line is
    /// no key, never a fall-through); else the keyring (a failure is "no keyring"); else, on
    /// Linux, `credentials_dir/htui-qdrant-key` ([`QDRANT_KEY_CREDENTIAL`]).
    Headless {
        /// `Some` exactly when `--qdrant-key-stdin` was given: the line read at worker start.
        stdin: Option<&'a str>,
        /// `$CREDENTIALS_DIRECTORY` as the caller read it (a directory, not the secret; passed in
        /// so tests need no `set_var`). Read on Linux only.
        credentials_dir: Option<&'a std::path::Path>,
    },
}

impl core::fmt::Debug for KeyHost<'_> {
    /// Whether stdin is a source, never what it holds.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Interactive => f.write_str("Interactive"),
            Self::Headless {
                stdin,
                credentials_dir,
            } => f
                .debug_struct("Headless")
                .field("stdin", &stdin.is_some())
                .field("credentials_dir", credentials_dir)
                .finish(),
        }
    }
}

/// Why no Qdrant API key could be read. No variant carries the key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QdrantKeyError {
    /// [`KeyHost::Interactive`]'s keyring failed.
    #[error("the Qdrant API key could not be read from the OS keyring: {0}")]
    Keyring(String),
    /// The credential exists and could not be read.
    #[error("the systemd credential {path} could not be read: {why}")]
    Credential {
        /// Its path.
        path: String,
        /// The OS error.
        why: String,
    },
}

/// MOD-158 D4: the Qdrant API key. `env` (`HTUI_QDRANT_API_KEY`, when non-blank) first, then
/// `host`'s sources. `keyring` is [`get_qdrant_api_key`] in production; a test passes a closure,
/// so no case reads a keyring. Never Postgres, `argv` or a plaintext file.
///
/// No key anywhere is `Ok(None)`, not a refusal as [`headless_dsn`]'s is: a Qdrant without a key
/// is allowed (`docs/ANA-37.md` §8 Q2).
///
/// # Errors
///
/// [`QdrantKeyError`]; never the key.
pub fn qdrant_api_key(
    env: Option<&str>,
    host: KeyHost<'_>,
    keyring: &dyn Fn() -> Result<Option<String>>,
) -> core::result::Result<Option<Zeroizing<String>>, QdrantKeyError> {
    let owned = |key: &str| Zeroizing::new(key.to_owned());
    if let Some(key) = env.and_then(non_blank) {
        return Ok(Some(owned(key)));
    }
    match host {
        KeyHost::Interactive => {
            // The keyring answers a plain `String`: wrapped at once.
            let key = keyring()
                .map_err(|err| QdrantKeyError::Keyring(err.to_string()))?
                .map(Zeroizing::new);
            Ok(key.as_deref().and_then(|key| non_blank(key)).map(owned))
        }
        KeyHost::Headless {
            stdin: Some(line), ..
        } => Ok(non_blank(line).map(owned)),
        KeyHost::Headless {
            stdin: None,
            credentials_dir,
        } => {
            match keyring() {
                Ok(Some(key)) => {
                    let key = Zeroizing::new(key);
                    if let Some(key) = non_blank(&key) {
                        return Ok(Some(owned(key)));
                    }
                }
                Ok(None) => {}
                // A headless keyring that cannot be read is no keyring, but a locked keyring with
                // no credential must not run keyless without a trace (MOD-158 R1). The error
                // carries no key.
                Err(err) => tracing::debug!(
                    "the Qdrant API key could not be read from the OS keyring ({err}); \
                     trying the systemd credential"
                ),
            }
            headless_key_credential(credentials_dir)
        }
    }
}

/// The last headless source: `credentials_dir/htui-qdrant-key`, trimmed, on Linux; a missing or
/// blank file is no key.
#[cfg(target_os = "linux")]
fn headless_key_credential(
    credentials_dir: Option<&std::path::Path>,
) -> core::result::Result<Option<Zeroizing<String>>, QdrantKeyError> {
    let Some(dir) = credentials_dir else {
        return Ok(None);
    };
    let path = dir.join(QDRANT_KEY_CREDENTIAL);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let text = Zeroizing::new(text);
            Ok(non_blank(&text).map(|key| Zeroizing::new(key.to_owned())))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(QdrantKeyError::Credential {
            path: path.display().to_string(),
            why: err.to_string(),
        }),
    }
}

/// Off Linux there is no systemd credential: no key.
#[cfg(not(target_os = "linux"))]
fn headless_key_credential(
    _credentials_dir: Option<&std::path::Path>,
) -> core::result::Result<Option<Zeroizing<String>>, QdrantKeyError> {
    Ok(None)
}

/// Retrieves the retired keyring Qdrant URL, if any. Read only for the once-only offer (MOD-158
/// D10): nothing else may treat it as the URL.
pub fn get_qdrant_url() -> Result<Option<String>> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &*fake() {
        return match fake {
            Fake::Slot(slots) => Ok(slots.qdrant_url.clone().filter(|u| !u.trim().is_empty())),
            Fake::Broken(why) => Err(fake_failure("read", QDRANT_URL_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_URL_USER)?.get()
}

/// Stores a Qdrant URL in the retired keyring entry. **Tests only** (MOD-158 D10): nothing in
/// htui writes the entry any more, so a case plants the old entry the offer reads.
#[cfg(feature = "test-support")]
pub fn set_qdrant_url(url: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.qdrant_url = Some(url.to_owned());
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("store", QDRANT_URL_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_URL_USER)?.set(url)
}

/// Removes the retired keyring Qdrant URL: the offer's "use it" and "discard" (MOD-158 D10).
pub fn clear_qdrant_url() -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.qdrant_url = None;
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("remove", QDRANT_URL_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_URL_USER)?.clear()
}

/// Retrieves the stored Qdrant API key, if any.
pub fn get_qdrant_api_key() -> Result<Option<String>> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &*fake() {
        return match fake {
            Fake::Slot(slots) => Ok(slots.qdrant_key.clone().filter(|k| !k.trim().is_empty())),
            Fake::Broken(why) => Err(fake_failure("read", QDRANT_KEY_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_KEY_USER)?.get()
}

/// Stores the Qdrant API key in the keyring.
pub fn set_qdrant_api_key(api_key: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.qdrant_key = Some(api_key.to_owned());
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("store", QDRANT_KEY_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_KEY_USER)?.set(api_key)
}

/// Removes the Qdrant API key from the keyring.
pub fn clear_qdrant_api_key() -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                slots.qdrant_key = None;
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("remove", QDRANT_KEY_USER, why)),
        };
    }
    Slot::open(SERVICE, QDRANT_KEY_USER)?.clear()
}

/// The fake field for one of the Infisical users.
#[cfg(feature = "test-support")]
fn infisical_field<'a>(slots: &'a mut FakeSlots, user: &str) -> &'a mut Option<String> {
    match user {
        INFISICAL_URL_USER => &mut slots.infisical_url,
        INFISICAL_CLIENT_ID_USER => &mut slots.infisical_client_id,
        INFISICAL_CLIENT_SECRET_USER => &mut slots.infisical_client_secret,
        INFISICAL_WRITE_MARK_USER => &mut slots.infisical_write_mark,
        other => unreachable!("not an Infisical keyring user: {other}"),
    }
}

/// Reads one Infisical entry; blank reads as `None` (as [`Slot::get`]).
fn read_slot(user: &'static str) -> Result<Option<String>> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => Ok(infisical_field(slots, user)
                .clone()
                .filter(|value| !value.trim().is_empty())),
            Fake::Broken(why) => Err(fake_failure("read", user, why)),
        };
    }
    Slot::open(SERVICE, user)?.get()
}

/// Writes one Infisical entry. Under the fake, `refuse_store == Some(user)` fails the write the way
/// `Fake::Broken` would, and changes nothing.
fn write_slot(user: &'static str, value: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) if slots.refuse_store.as_deref() == Some(user) => {
                Err(fake_failure("store", user, "refused by the test"))
            }
            Fake::Slot(slots) => {
                *infisical_field(slots, user) = Some(value.to_owned());
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("store", user, why)),
        };
    }
    Slot::open(SERVICE, user)?.set(value)
}

/// Removes one Infisical entry; a missing entry is `Ok(())`.
fn remove_slot(user: &'static str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) => {
                *infisical_field(slots, user) = None;
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("remove", user, why)),
        };
    }
    Slot::open(SERVICE, user)?.clear()
}

/// The stored Infisical base URL, if any (D7; the Qdrant URL's shape).
///
/// # Errors
///
/// [`StoreError::Backend`] for any keyring failure other than a missing entry.
pub fn get_infisical_url() -> Result<Option<String>> {
    read_slot(INFISICAL_URL_USER)
}

/// Stores the Infisical base URL. Not validated here: `htui-secrets` normalises it, and M4 calls
/// that before storing.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the write.
pub fn set_infisical_url(url: &str) -> Result<()> {
    write_slot(INFISICAL_URL_USER, url)
}

/// Removes the Infisical base URL. A missing entry is `Ok(())`.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the delete.
pub fn clear_infisical_url() -> Result<()> {
    remove_slot(INFISICAL_URL_USER)
}

/// The stored write mark, if any (MOD-90 D1, D4: a missing one, from a keyring written before
/// MOD-90, is `None`). Blank reads as `None`, as every Infisical entry.
///
/// # Errors
///
/// [`StoreError::Backend`] for any keyring failure other than a missing entry.
pub fn get_infisical_write_mark() -> Result<Option<String>> {
    read_slot(INFISICAL_WRITE_MARK_USER)
}

/// Replaces the write mark (MOD-90 D1). Honours the fake's `refuse_store`. Nothing removes the
/// mark.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the write.
pub fn set_infisical_write_mark(mark: &str) -> Result<()> {
    write_slot(INFISICAL_WRITE_MARK_USER, mark)
}

/// How the error for a half-stored identity starts (MOD-10 M4 blueprint A-7): the one prefix
/// `Settings > Secrets` tells "half stored" from "unreadable" by. Both reach it as
/// [`StoreError::Backend`]; only the message differs. No value is in either message.
pub const HALF_STORED_IDENTITY: &str = "the Infisical machine identity is half stored";

/// What the keyring holds of the machine identity (CLEAN-8 #7).
#[derive(Debug)]
pub enum IdentityRead {
    /// Both halves.
    Stored(MachineIdentity),
    /// Neither half.
    NotStored,
    /// One half; `missing` is the absent half's user ([`INFISICAL_CLIENT_ID_USER`] or
    /// [`INFISICAL_CLIENT_SECRET_USER`]).
    HalfStored {
        /// The absent half's keyring user name.
        missing: &'static str,
    },
}

/// The half-identity sentence, byte for byte what [`get_machine_identity`]'s error carries
/// (CLEAN-8 #7: built here only). Names the missing slot, never a value.
#[must_use]
pub fn half_identity_sentence(missing: &str) -> String {
    format!("{HALF_STORED_IDENTITY}: {SERVICE}/{missing} is missing; enter the identity again")
}

/// The error for an identity with one half stored and the other, `missing`, absent.
fn half_identity(missing: &str) -> StoreError {
    StoreError::Backend(half_identity_sentence(missing))
}

/// The stored machine identity, typed (D7, CLEAN-8 #7): both halves, neither, or which half is
/// missing.
///
/// # Errors
///
/// [`StoreError::Backend`] for a keyring failure only. The message never carries a value.
pub fn read_machine_identity() -> Result<IdentityRead> {
    let id = read_slot(INFISICAL_CLIENT_ID_USER)?;
    let secret = read_slot(INFISICAL_CLIENT_SECRET_USER)?.map(Zeroizing::new);
    match (id, secret) {
        // `take` moves the allocation into the identity: no copy, and the emptied wrapper drops
        // harmlessly.
        (Some(id), Some(mut secret)) => Ok(IdentityRead::Stored(MachineIdentity::new(
            id,
            std::mem::take(&mut *secret),
        ))),
        (None, None) => Ok(IdentityRead::NotStored),
        (Some(_), None) => Ok(IdentityRead::HalfStored {
            missing: INFISICAL_CLIENT_SECRET_USER,
        }),
        (None, Some(_)) => Ok(IdentityRead::HalfStored {
            missing: INFISICAL_CLIENT_ID_USER,
        }),
    }
}

/// The stored machine identity (D7): both halves → `Some`, neither → `None`.
///
/// # Errors
///
/// [`StoreError::Backend`] for a keyring failure, **and** for a half-stored identity, naming the
/// missing half ([`half_identity_sentence`]). A half identity is not "no identity". The message
/// never carries a value.
pub fn get_machine_identity() -> Result<Option<MachineIdentity>> {
    match read_machine_identity()? {
        IdentityRead::Stored(identity) => Ok(Some(identity)),
        IdentityRead::NotStored => Ok(None),
        IdentityRead::HalfStored { missing } => Err(half_identity(missing)),
    }
}

/// Writes both halves: client ID first, then client secret. If the secret write fails, both
/// entries are removed (A-1: an old secret must not outlive a new client ID), and the write error
/// is returned.
///
/// # Errors
///
/// [`StoreError::Backend`] when either write fails.
pub fn set_machine_identity(identity: &MachineIdentity) -> Result<()> {
    write_slot(INFISICAL_CLIENT_ID_USER, identity.client_id())?;
    if let Err(err) = write_slot(INFISICAL_CLIENT_SECRET_USER, identity.client_secret()) {
        // Best effort, both attempted: the write error is the one worth reporting.
        let _ = remove_slot(INFISICAL_CLIENT_ID_USER);
        let _ = remove_slot(INFISICAL_CLIENT_SECRET_USER);
        return Err(err);
    }
    Ok(())
}

/// Removes both halves. Both removals are attempted; the first error is returned.
///
/// # Errors
///
/// [`StoreError::Backend`] when either removal fails.
pub fn clear_machine_identity() -> Result<()> {
    let id = remove_slot(INFISICAL_CLIENT_ID_USER);
    let secret = remove_slot(INFISICAL_CLIENT_SECRET_USER);
    id.and(secret)
}

/// The first segment of every component password's keyring user (MOD-117 M3 D5).
pub const COMPONENT_PASSWORD_PREFIX: &str = "component-password";

/// The keyring user of the password of `workspace`'s instance of `service`:
/// `component-password/<workspace uuid>/<service>` (MOD-117 M3 D5). `service` is the frozen
/// compose service name, so the user never moves with a slug.
#[must_use]
pub fn component_password_user(workspace: WorkspaceId, service: &str) -> String {
    format!("{COMPONENT_PASSWORD_PREFIX}/{workspace}/{service}")
}

/// The stored password of `workspace`'s instance of `service`, if any (MOD-117 M3 D5). A missing
/// or blank entry reads as `None`. Blocking: async callers use `spawn_blocking`.
///
/// # Errors
///
/// [`StoreError::Backend`] for any keyring failure other than a missing entry: an unreadable
/// keyring is not an empty one, and a caller must never generate over it (R-SEC-4). The message
/// never carries a value.
pub fn get_component_password(
    workspace: WorkspaceId,
    service: &str,
) -> Result<Option<Zeroizing<String>>> {
    let user = component_password_user(workspace, service);
    #[cfg(feature = "test-support")]
    if let Some(fake) = &*fake() {
        return match fake {
            Fake::Slot(slots) => Ok(slots
                .component_passwords
                .get(&user)
                .filter(|value| !value.trim().is_empty())
                .map(|value| Zeroizing::new(value.clone()))),
            Fake::Broken(why) => Err(fake_failure("read", &user, why)),
        };
    }
    Ok(Slot::open(SERVICE, &user)?.get()?.map(Zeroizing::new))
}

/// Stores the password of `workspace`'s instance of `service` (MOD-117 M3 D5), replacing whatever
/// was there. Honours the fake's `refuse_store`. Blocking: async callers use `spawn_blocking`.
///
/// # Errors
///
/// [`StoreError::Backend`] when the keyring refuses the write. The message never carries the
/// password.
pub fn set_component_password(workspace: WorkspaceId, service: &str, password: &str) -> Result<()> {
    let user = component_password_user(workspace, service);
    #[cfg(feature = "test-support")]
    if let Some(fake) = &mut *fake() {
        return match fake {
            Fake::Slot(slots) if slots.refuse_store.as_deref() == Some(user.as_str()) => {
                Err(fake_failure("store", &user, "refused by the test"))
            }
            Fake::Slot(slots) => {
                slots.component_passwords.insert(user, password.to_owned());
                Ok(())
            }
            Fake::Broken(why) => Err(fake_failure("store", &user, why)),
        };
    }
    Slot::open(SERVICE, &user)?.set(password)
}

/// One keyring entry, plus the `service/user` pair its error messages quote.
///
/// A value rather than three `(service, user)` free functions because of the unit tests below:
/// `keyring::mock` keeps the secret **in the entry**, so two `Entry::new` calls for the same names
/// are two unrelated credentials and a round trip has to go through one of them. Production opens
/// a fresh slot per call, which is what the real backends want anyway.
struct Slot {
    /// The credential this slot reads and writes.
    entry: Entry,
    /// `"<service>/<user>"`, for the one error shape this module produces.
    name: String,
}

impl Slot {
    /// Opens the entry named `(service, user)` through the default credential builder.
    fn open(service: &str, user: &str) -> Result<Self> {
        let name = format!("{service}/{user}");
        let entry = Entry::new(service, user).map_err(|err| backend("open", &name, &err))?;
        Ok(Self { entry, name })
    }

    /// The stored secret, with a missing entry and a blank one both reading as `None`.
    fn get(&self) -> Result<Option<String>> {
        match self.entry.get_password() {
            Ok(dsn) if dsn.trim().is_empty() => Ok(None),
            Ok(dsn) => Ok(Some(dsn)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(backend("read", &self.name, &err)),
        }
    }

    /// Replaces whatever was there.
    fn set(&self, dsn: &str) -> Result<()> {
        self.entry
            .set_password(dsn)
            .map_err(|err| backend("store", &self.name, &err))
    }

    /// Removes the entry. A missing entry is `Ok(())`.
    fn clear(&self) -> Result<()> {
        match self.entry.delete_credential() {
            // `delete_credential`, not the 2.x `delete_password` (blueprint C.3).
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(backend("remove", &self.name, &err)),
        }
    }
}

/// The one error shape this module produces.
///
/// `err` is a `Display` rather than a [`KeyringError`] so the `test-support` fake produces the
/// platform path's sentence byte for byte instead of a second, almost-identical one.
fn backend(verb: &str, name: &str, err: &dyn core::fmt::Display) -> StoreError {
    StoreError::Backend(format!("cannot {verb} the keyring entry ({name}): {err}"))
}

#[cfg(test)]
mod tests {
    use super::{SERVICE, Slot, USER};
    use keyring::Entry;

    /// Installs `keyring::mock` as the default credential builder, once per test binary.
    ///
    /// Without it every case here would write a real credential into the Windows Credential
    /// Manager, the login keychain or the secret service - and leave it behind whenever one
    /// panicked before its `clear`. The mock is platform-independent, keeps the secret in the
    /// entry and touches no OS store at all, so `cargo test` provably creates no `htui*`
    /// credential. It has to be installed before the first `Entry::new`, which is why every
    /// helper below goes through [`mock_slot`].
    fn install_mock() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        });
    }

    /// A slot backed by the mock store. Never [`SERVICE`]: a test must not read, overwrite or
    /// delete the DSN the user stored with `htui --set-dsn`.
    fn mock_slot(user: &str) -> Slot {
        install_mock();
        Slot::open("htui-test", user).expect("open a mock entry")
    }

    #[test]
    fn a_dsn_round_trips_and_a_missing_entry_is_none() {
        let slot = mock_slot("round-trip");
        assert_eq!(
            slot.get().expect("read"),
            None,
            "an entry nothing was written to holds nothing"
        );

        slot.set("postgres://u:p@h:5433/db").expect("store");
        assert_eq!(
            slot.get().expect("read"),
            Some("postgres://u:p@h:5433/db".to_owned())
        );

        slot.set("postgres://u:p@h:5433/other").expect("replace");
        assert_eq!(
            slot.get().expect("read"),
            Some("postgres://u:p@h:5433/other".to_owned()),
            "a second store replaces rather than appends"
        );

        slot.clear().expect("clear");
        assert_eq!(slot.get().expect("read"), None);
        slot.clear().expect("clearing twice is not an error");
    }

    #[test]
    fn a_blank_entry_reads_as_no_dsn() {
        let slot = mock_slot("blank");
        slot.set("   ").expect("store");
        assert_eq!(
            slot.get().expect("read"),
            None,
            "whitespace is what a mis-typed --set-dsn leaves; it is not a DSN"
        );
        slot.clear().expect("clear");
    }

    #[test]
    fn the_real_entry_is_named_exactly_as_the_plan_says() {
        assert_eq!((SERVICE, USER), ("htui", "postgres-dsn"));
    }

    /// The same round trip against the real platform store, for a manual run.
    ///
    /// Builds its credential from `keyring::default` rather than `Entry::new`, so it stays honest
    /// even under `--include-ignored`, where another case in this module has already replaced the
    /// default builder with the mock. The service name carries the pid, and the entry is removed
    /// on the way out - but it is `#[ignore]`d because a panic in between would leave a real
    /// credential behind.
    #[test]
    #[ignore = "writes a real OS credential; run manually with `cargo test -- --ignored`"]
    fn the_real_backend_round_trips_too() {
        let service = format!("htui-test-{}", std::process::id());
        let user = "round-trip";
        assert_ne!(service, SERVICE, "the tests own their own service name");

        let credential = keyring::default::default_credential_builder()
            .build(None, &service, user)
            .expect("build a platform credential");
        let slot = Slot {
            entry: Entry::new_with_credential(credential),
            name: format!("{service}/{user}"),
        };

        slot.clear().expect("whatever a crashed run left behind");
        assert_eq!(slot.get().expect("read"), None);
        slot.set("postgres://u:p@h:5433/db").expect("store");
        assert_eq!(
            slot.get().expect("read"),
            Some("postgres://u:p@h:5433/db".to_owned())
        );
        slot.clear().expect("clear");
        assert_eq!(slot.get().expect("read"), None);
    }
}

/// `htui worker`'s DSN sources (MOD-41 PRD D3, blueprint §13.4), over the process-wide fake
/// keyring: never the developer's.
#[cfg(test)]
mod headless_dsn_tests {
    use super::{
        CREDENTIAL_NAME, DsnSourceError, DsnSources, FAKE_DSN_READS, headless_dsn, set_dsn,
    };
    use crate::testkit::{mock_keyring, mock_keyring_broken};
    use std::io::Cursor;
    use std::sync::atomic::Ordering;

    /// Keyring reads answered by the fake so far; stable while a `mock_keyring` guard is held.
    fn keyring_reads() -> usize {
        FAKE_DSN_READS.load(Ordering::SeqCst)
    }

    /// A DSN nothing else in these cases spells, so an answer names its source.
    const KEYRING_DSN: &str = "postgres://keyring@h:5432/db";
    /// What `--dsn-stdin` is handed.
    const STDIN_DSN: &str = "postgres://stdin@h:5432/db";
    /// What the systemd credential holds.
    #[cfg(target_os = "linux")]
    const CREDENTIAL_DSN: &str = "postgres://credential@h:5432/db";

    /// A credentials directory holding `htui-dsn` with `text` in it.
    #[cfg(target_os = "linux")]
    fn credentials(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a credentials directory");
        std::fs::write(dir.path().join(CREDENTIAL_NAME), text).expect("write the credential");
        dir
    }

    #[tokio::test]
    async fn stdin_wins_and_the_keyring_is_not_read() {
        let guard = mock_keyring().await;
        set_dsn(KEYRING_DSN).expect("the fake keyring stores");
        let reads = keyring_reads();
        let mut stdin = Cursor::new(format!("{STDIN_DSN}\n").into_bytes());
        let dsn = headless_dsn(DsnSources {
            stdin: Some(&mut stdin),
            credentials_dir: None,
        })
        .expect("stdin holds a DSN");
        assert_eq!(dsn.as_str(), STDIN_DSN, "--dsn-stdin is explicit and wins");
        assert_eq!(
            keyring_reads(),
            reads,
            "--dsn-stdin never reads the keyring"
        );
        drop(guard);

        let _broken = mock_keyring_broken().await;
        let reads = keyring_reads();
        let mut stdin = Cursor::new(format!("{STDIN_DSN}\n").into_bytes());
        let dsn = headless_dsn(DsnSources {
            stdin: Some(&mut stdin),
            credentials_dir: None,
        })
        .expect("stdin wins even over a keyring that cannot be opened");
        assert_eq!(dsn.as_str(), STDIN_DSN);
        assert_eq!(
            keyring_reads(),
            reads,
            "a keyring that cannot be opened is never opened under --dsn-stdin"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_keyring_is_read_before_the_credential() {
        let _guard = mock_keyring().await;
        set_dsn(KEYRING_DSN).expect("the fake keyring stores");
        let dir = credentials(CREDENTIAL_DSN);
        let dsn = headless_dsn(DsnSources {
            stdin: None,
            credentials_dir: Some(dir.path()),
        })
        .expect("the keyring holds a DSN");
        assert_eq!(
            dsn.as_str(),
            KEYRING_DSN,
            "the keyring comes first (plan D14)"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_missing_keyring_falls_back_to_the_credential() {
        let _broken = mock_keyring_broken().await;
        let dir = credentials(&format!("{CREDENTIAL_DSN}\n"));
        let dsn = headless_dsn(DsnSources {
            stdin: None,
            credentials_dir: Some(dir.path()),
        })
        .expect("a keyring-less host reads the credential");
        assert_eq!(
            dsn.as_str(),
            CREDENTIAL_DSN,
            "a keyring error is no keyring, not a failure; the credential is trimmed"
        );
    }

    #[tokio::test]
    async fn no_source_is_an_error_naming_all_three() {
        let _guard = mock_keyring().await;
        let err = headless_dsn(DsnSources {
            stdin: None,
            credentials_dir: None,
        })
        .expect_err("an empty keyring and no credentials directory hold no DSN");
        assert_eq!(
            err,
            DsnSourceError::NoSource {
                keyring: "empty".to_owned()
            }
        );
        let text = err.to_string();
        for source in ["keyring", "CREDENTIALS_DIRECTORY", "--dsn-stdin"] {
            assert!(
                text.contains(source),
                "the refusal names {source}, got {text}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_credential_is_read_only_from_the_given_directory() {
        let _guard = mock_keyring().await;
        let elsewhere = credentials(CREDENTIAL_DSN);
        let given = tempfile::tempdir().expect("an empty credentials directory");
        let err = headless_dsn(DsnSources {
            stdin: None,
            credentials_dir: Some(given.path()),
        })
        .expect_err("a credential outside the given directory is not a source");
        assert!(
            matches!(err, DsnSourceError::NoSource { .. }),
            "got {err:?}"
        );
        drop(elsewhere);
    }

    #[tokio::test]
    async fn a_blank_line_is_no_dsn() {
        let _guard = mock_keyring().await;
        set_dsn(KEYRING_DSN).expect("the fake keyring stores");
        let mut stdin = Cursor::new(b"   \n".to_vec());
        let err = headless_dsn(DsnSources {
            stdin: Some(&mut stdin),
            credentials_dir: None,
        })
        .expect_err("a blank line is no DSN");
        assert_eq!(
            err,
            DsnSourceError::EmptyStdin,
            "explicit wins: a blank --dsn-stdin never falls through to the keyring"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_credential_file_holding_only_whitespace_is_no_dsn() {
        let _guard = mock_keyring().await;
        let dir = credentials(" \n\t\n");
        let err = headless_dsn(DsnSources {
            stdin: None,
            credentials_dir: Some(dir.path()),
        })
        .expect_err("whitespace is not a DSN");
        assert!(
            matches!(err, DsnSourceError::NoSource { .. }),
            "got {err:?}"
        );
    }
}

/// MOD-158 D4: the Qdrant API key's sources. Every keyring answer is a closure, so no case reads
/// the developer's keyring or the process-wide fake (blueprint R-6), and no case reads the
/// process environment (P-13).
#[cfg(test)]
mod qdrant_key_tests {
    #[cfg(target_os = "linux")]
    use std::cell::Cell;

    use htui_core::store::{Result, StoreError};

    use super::{KeyHost, QDRANT_KEY_CREDENTIAL, QdrantEnv, QdrantKeyError, qdrant_api_key};

    /// Distinct values, so an answer names its source.
    const ENV_KEY: &str = "env-key-1";
    const STDIN_KEY: &str = "stdin-key-2";
    const KEYRING_KEY: &str = "keyring-key-3";
    #[cfg(target_os = "linux")]
    const CREDENTIAL_KEY: &str = "credential-key-4";

    /// A keyring that must not be read.
    fn unread() -> Result<Option<String>> {
        panic!("the keyring is not read")
    }

    /// A keyring holding [`KEYRING_KEY`].
    fn holding() -> Result<Option<String>> {
        Ok(Some(KEYRING_KEY.to_owned()))
    }

    /// A keyring holding nothing.
    fn empty() -> Result<Option<String>> {
        Ok(None)
    }

    /// A keyring that cannot be opened.
    fn broken() -> Result<Option<String>> {
        Err(StoreError::Backend("no secret service".to_owned()))
    }

    /// A credentials directory holding `htui-qdrant-key` with `text` in it.
    #[cfg(target_os = "linux")]
    fn credentials(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a credentials directory");
        std::fs::write(dir.path().join(QDRANT_KEY_CREDENTIAL), text).expect("write the credential");
        dir
    }

    fn key(
        answer: core::result::Result<Option<zeroize::Zeroizing<String>>, QdrantKeyError>,
    ) -> Option<String> {
        answer
            .expect("a key source answers")
            .map(|key| key.as_str().to_owned())
    }

    #[test]
    fn the_env_key_wins_and_the_keyring_is_not_read() {
        assert_eq!(
            key(qdrant_api_key(Some(ENV_KEY), KeyHost::Interactive, &unread)),
            Some(ENV_KEY.to_owned())
        );
        assert_eq!(
            key(qdrant_api_key(
                Some(ENV_KEY),
                KeyHost::Headless {
                    stdin: Some(STDIN_KEY),
                    credentials_dir: None,
                },
                &unread,
            )),
            Some(ENV_KEY.to_owned()),
            "HTUI_QDRANT_API_KEY comes before every other source (D4)"
        );
    }

    #[test]
    fn a_blank_env_key_is_unset() {
        assert_eq!(
            key(qdrant_api_key(Some("  \t"), KeyHost::Interactive, &holding)),
            Some(KEYRING_KEY.to_owned())
        );
        assert_eq!(
            key(qdrant_api_key(Some(""), KeyHost::Interactive, &holding)),
            Some(KEYRING_KEY.to_owned())
        );
        let env = QdrantEnv::new(Some(" ".to_owned()), Some("\n".to_owned()));
        assert!(env.url.is_none(), "a blank HTUI_QDRANT_URL is unset");
        assert!(
            env.api_key.is_none(),
            "a blank HTUI_QDRANT_API_KEY is unset"
        );
        let env = QdrantEnv::new(
            Some(" http://q:6334 ".to_owned()),
            Some(format!(" {ENV_KEY}\n")),
        );
        assert_eq!(env.url.as_deref(), Some("http://q:6334"));
        assert_eq!(env.api_key.as_deref().map(String::as_str), Some(ENV_KEY));
    }

    #[test]
    fn interactive_reads_the_keyring_and_a_failure_is_an_error() {
        assert_eq!(
            key(qdrant_api_key(None, KeyHost::Interactive, &holding)),
            Some(KEYRING_KEY.to_owned())
        );
        assert_eq!(
            key(qdrant_api_key(None, KeyHost::Interactive, &empty)),
            None
        );
        let err = qdrant_api_key(None, KeyHost::Interactive, &broken)
            .expect_err("an interactive keyring failure is not 'no key'");
        assert!(matches!(err, QdrantKeyError::Keyring(_)), "got {err:?}");
        let text = err.to_string();
        assert!(text.contains("OS keyring"), "{text}");
        assert!(text.contains("no secret service"), "{text}");
    }

    #[test]
    fn a_headless_stdin_key_wins_and_nothing_else_is_read() {
        let headless = |stdin| KeyHost::Headless {
            stdin,
            credentials_dir: None,
        };
        assert_eq!(
            key(qdrant_api_key(None, headless(Some(STDIN_KEY)), &unread)),
            Some(STDIN_KEY.to_owned())
        );
        assert_eq!(
            key(qdrant_api_key(None, headless(Some(" \n")), &unread)),
            None,
            "explicit wins: a blank --qdrant-key-stdin line never falls through to the keyring"
        );
        #[cfg(target_os = "linux")]
        {
            let dir = credentials(CREDENTIAL_KEY);
            assert_eq!(
                key(qdrant_api_key(
                    None,
                    KeyHost::Headless {
                        stdin: Some(STDIN_KEY),
                        credentials_dir: Some(dir.path()),
                    },
                    &unread,
                )),
                Some(STDIN_KEY.to_owned()),
                "the credential is not read either"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn headless_reads_the_keyring_before_the_credential() {
        let dir = credentials(CREDENTIAL_KEY);
        let reads = Cell::new(0);
        let counting = || {
            reads.set(reads.get() + 1);
            holding()
        };
        assert_eq!(
            key(qdrant_api_key(
                None,
                KeyHost::Headless {
                    stdin: None,
                    credentials_dir: Some(dir.path()),
                },
                &counting,
            )),
            Some(KEYRING_KEY.to_owned())
        );
        assert_eq!(reads.get(), 1);
        assert_eq!(
            key(qdrant_api_key(
                None,
                KeyHost::Headless {
                    stdin: None,
                    credentials_dir: Some(dir.path()),
                },
                &empty,
            )),
            Some(CREDENTIAL_KEY.to_owned()),
            "an empty keyring falls back to the credential"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_headless_keyring_failure_falls_back_to_the_credential() {
        let dir = credentials(&format!("{CREDENTIAL_KEY}\n"));
        assert_eq!(
            key(qdrant_api_key(
                None,
                KeyHost::Headless {
                    stdin: None,
                    credentials_dir: Some(dir.path()),
                },
                &broken,
            )),
            Some(CREDENTIAL_KEY.to_owned()),
            "a headless keyring error is no keyring; the credential is trimmed"
        );
    }

    /// The log lines a closure writes at `debug` and above, captured by a scoped subscriber.
    fn logged(run: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("log buffer").extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer({
                let buffer = buffer.clone();
                move || buffer.clone()
            })
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        let bytes = buffer.0.lock().expect("log buffer").clone();
        String::from_utf8(bytes).expect("utf-8 logs")
    }

    /// MOD-158 R1 (A-L3): a headless keyring that cannot be read is no keyring, but it leaves a
    /// trace, so a locked keyring with no credential does not run keyless silently. The line names
    /// the keyring's error, never a key.
    #[test]
    fn a_headless_keyring_failure_is_logged_without_a_key() {
        let logs = logged(|| {
            assert_eq!(
                key(qdrant_api_key(
                    None,
                    KeyHost::Headless {
                        stdin: None,
                        credentials_dir: None,
                    },
                    &broken,
                )),
                None
            );
        });
        assert!(logs.contains(" DEBUG "), "{logs}");
        assert!(logs.contains("no secret service"), "{logs}");
        for value in [ENV_KEY, STDIN_KEY, KEYRING_KEY, CREDENTIAL_KEY] {
            assert!(!logs.contains(value), "{logs}");
        }
        let quiet = logged(|| {
            let _ = qdrant_api_key(
                None,
                KeyHost::Headless {
                    stdin: None,
                    credentials_dir: None,
                },
                &empty,
            );
        });
        assert!(
            quiet.is_empty(),
            "an empty keyring is not a failure: {quiet}"
        );
    }

    #[test]
    fn no_key_anywhere_is_none_not_an_error() {
        let empty_dir = tempfile::tempdir().expect("an empty credentials directory");
        for keyring in [&empty as &dyn Fn() -> Result<Option<String>>, &broken] {
            assert_eq!(
                key(qdrant_api_key(
                    None,
                    KeyHost::Headless {
                        stdin: None,
                        credentials_dir: Some(empty_dir.path()),
                    },
                    keyring,
                )),
                None,
                "a Qdrant without a key is allowed (ANA-37 §8 Q2)"
            );
            assert_eq!(
                key(qdrant_api_key(
                    None,
                    KeyHost::Headless {
                        stdin: None,
                        credentials_dir: None,
                    },
                    keyring,
                )),
                None
            );
        }
        assert_eq!(
            key(qdrant_api_key(None, KeyHost::Interactive, &empty)),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unreadable_credential_names_its_path_and_never_the_key() {
        let dir = tempfile::tempdir().expect("a credentials directory");
        let path = dir.path().join(QDRANT_KEY_CREDENTIAL);
        std::fs::create_dir(&path).expect("a directory where the credential should be");
        let err = qdrant_api_key(
            None,
            KeyHost::Headless {
                stdin: None,
                credentials_dir: Some(dir.path()),
            },
            &broken,
        )
        .expect_err("a credential that exists and cannot be read is a failure");
        let QdrantKeyError::Credential { path: named, .. } = &err else {
            panic!("expected Credential, got {err:?}");
        };
        assert_eq!(named, &path.display().to_string());
        let text = err.to_string();
        assert!(text.contains(QDRANT_KEY_CREDENTIAL), "{text}");
        for value in [ENV_KEY, STDIN_KEY, KEYRING_KEY, CREDENTIAL_KEY] {
            assert!(!text.contains(value), "{text}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_blank_credential_is_no_key() {
        let dir = credentials(" \n\t\n");
        assert_eq!(
            key(qdrant_api_key(
                None,
                KeyHost::Headless {
                    stdin: None,
                    credentials_dir: Some(dir.path()),
                },
                &empty,
            )),
            None
        );
    }

    #[test]
    fn the_key_credential_is_named_htui_qdrant_key() {
        assert_eq!(QDRANT_KEY_CREDENTIAL, "htui-qdrant-key");
        assert_ne!(QDRANT_KEY_CREDENTIAL, super::CREDENTIAL_NAME);
    }

    #[test]
    fn qdrant_env_debug_never_prints_the_key() {
        let env = QdrantEnv::new(Some("http://q:6334".to_owned()), Some(ENV_KEY.to_owned()));
        let shown = format!("{env:?}");
        assert!(!shown.contains(ENV_KEY), "{shown}");
        assert!(
            shown.contains("http://q:6334"),
            "the URL is no secret: {shown}"
        );
        let host = KeyHost::Headless {
            stdin: Some(STDIN_KEY),
            credentials_dir: None,
        };
        let shown = format!("{host:?}");
        assert!(!shown.contains(STDIN_KEY), "{shown}");
    }
}

/// The Infisical base URL and machine identity slots (MOD-10 D7), over the process-wide fake
/// keyring: never the developer's. Every case takes its guard as its first statement (H-15), and no
/// assertion message ever prints a secret or an error text that could carry one (H-8).
#[cfg(test)]
mod machine_identity_tests {
    use super::{
        INFISICAL_CLIENT_ID_USER, INFISICAL_CLIENT_SECRET_USER, INFISICAL_URL_USER,
        INFISICAL_WRITE_MARK_USER, IdentityRead, SERVICE, clear_infisical_url,
        clear_machine_identity, get_infisical_url, get_machine_identity, read_machine_identity,
        set_infisical_url, set_machine_identity,
    };
    use crate::testkit::{
        BROKEN_KEYRING, fake_machine_identity, mock_keyring, mock_keyring_broken, refuse_fake_store,
    };
    use htui_core::secret::MachineIdentity;
    use htui_core::store::StoreError;

    /// What the fake holds for `(client_id, client_secret)`, owned, for comparing against
    /// [`fake_machine_identity`] without ever printing it.
    fn held(id: &str, secret: &str) -> (Option<String>, Option<String>) {
        (Some(id.to_owned()), Some(secret.to_owned()))
    }

    #[tokio::test]
    async fn the_infisical_entries_are_named_exactly_as_the_plan_says() {
        let _guard = mock_keyring().await;
        assert_eq!(SERVICE, "htui");
        assert_eq!(INFISICAL_URL_USER, "infisical-url");
        assert_eq!(INFISICAL_CLIENT_ID_USER, "infisical-client-id");
        assert_eq!(INFISICAL_CLIENT_SECRET_USER, "infisical-client-secret");
        assert_eq!(INFISICAL_WRITE_MARK_USER, "infisical-write-mark");
    }

    #[tokio::test]
    async fn the_infisical_url_round_trips_and_blank_reads_as_none() {
        let _guard = mock_keyring().await;
        assert_eq!(
            get_infisical_url().expect("an empty fake reads"),
            None,
            "nothing stored yet"
        );
        set_infisical_url("https://infisical.example").expect("the fake keyring stores");
        assert_eq!(
            get_infisical_url().expect("read"),
            Some("https://infisical.example".to_owned())
        );
        set_infisical_url("  ").expect("the fake keyring stores");
        assert_eq!(
            get_infisical_url().expect("read"),
            None,
            "a blank URL is no URL"
        );
        set_infisical_url("https://infisical.example").expect("the fake keyring stores");
        clear_infisical_url().expect("clear");
        assert_eq!(get_infisical_url().expect("read"), None);
        clear_infisical_url().expect("clearing twice is not an error");
    }

    #[tokio::test]
    async fn a_machine_identity_round_trips() {
        let _guard = mock_keyring().await;
        set_machine_identity(&MachineIdentity::new("cid-1", "csecret-1"))
            .expect("the fake keyring stores both halves");
        let identity = get_machine_identity()
            .expect("the fake keyring reads")
            .expect("both halves are stored");
        assert_eq!(identity.client_id(), "cid-1");
        assert!(
            identity.client_secret() == "csecret-1",
            "the client secret round-trips"
        );
        assert!(
            fake_machine_identity() == held("cid-1", "csecret-1"),
            "the fake holds both halves under their own users"
        );
    }

    #[tokio::test]
    async fn no_identity_reads_as_none() {
        let _guard = mock_keyring().await;
        assert!(
            matches!(get_machine_identity(), Ok(None)),
            "an empty keyring holds no identity, and that is not an error"
        );
    }

    #[tokio::test]
    async fn a_lone_client_id_is_an_error_naming_the_secret() {
        let _guard = mock_keyring().await;
        super::write_slot(INFISICAL_CLIENT_ID_USER, "cid-1").expect("the fake keyring stores");
        let text = get_machine_identity()
            .expect_err("a half identity is an error, not `None`")
            .to_string();
        assert!(
            text.contains("infisical-client-secret"),
            "the error names the missing half"
        );
    }

    #[tokio::test]
    async fn a_lone_client_secret_is_an_error_naming_the_client_id_and_never_the_secret() {
        let _guard = mock_keyring().await;
        super::write_slot(INFISICAL_CLIENT_SECRET_USER, "csecret-1")
            .expect("the fake keyring stores");
        let text = get_machine_identity()
            .expect_err("a half identity is an error, not `None`")
            .to_string();
        assert!(
            text.contains("infisical-client-id"),
            "the error names the missing half"
        );
        assert!(
            !text.contains("csecret-1"),
            "the error never carries the stored secret"
        );
    }

    /// CLEAN-8 #7: the typed read names the missing half; the wrapper's sentence is unchanged.
    #[tokio::test]
    async fn read_machine_identity_reports_the_missing_half_typed() {
        let _guard = mock_keyring().await;
        assert!(
            matches!(read_machine_identity(), Ok(IdentityRead::NotStored)),
            "an empty keyring holds no identity"
        );

        super::write_slot(INFISICAL_CLIENT_ID_USER, "cid-1").expect("the fake keyring stores");
        assert!(
            matches!(
                read_machine_identity(),
                Ok(IdentityRead::HalfStored {
                    missing: INFISICAL_CLIENT_SECRET_USER
                })
            ),
            "a lone client ID is missing its secret"
        );
        match get_machine_identity() {
            Err(StoreError::Backend(message)) => assert_eq!(
                message,
                "the Infisical machine identity is half stored: htui/infisical-client-secret is \
                 missing; enter the identity again"
            ),
            other => panic!("expected the half-identity error, got {:?}", other.is_ok()),
        }

        clear_machine_identity().expect("clear");
        super::write_slot(INFISICAL_CLIENT_SECRET_USER, "csecret-1")
            .expect("the fake keyring stores");
        assert!(
            matches!(
                read_machine_identity(),
                Ok(IdentityRead::HalfStored {
                    missing: INFISICAL_CLIENT_ID_USER
                })
            ),
            "a lone client secret is missing its client ID"
        );

        super::write_slot(INFISICAL_CLIENT_ID_USER, "cid-1").expect("the fake keyring stores");
        match read_machine_identity() {
            Ok(IdentityRead::Stored(identity)) => assert_eq!(identity.client_id(), "cid-1"),
            other => panic!("expected both halves, got {:?}", other.is_ok()),
        }
    }

    #[tokio::test]
    async fn a_blank_half_reads_as_absent() {
        let _guard = mock_keyring().await;
        super::write_slot(INFISICAL_CLIENT_ID_USER, "cid-1").expect("the fake keyring stores");
        super::write_slot(INFISICAL_CLIENT_SECRET_USER, "   ").expect("the fake keyring stores");
        let text = get_machine_identity()
            .expect_err("a blank half is a missing half")
            .to_string();
        assert!(
            text.contains("infisical-client-secret"),
            "the blank half is the one named as missing"
        );
    }

    #[tokio::test]
    async fn a_failed_secret_write_leaves_nothing() {
        let _guard = mock_keyring().await;
        refuse_fake_store(INFISICAL_CLIENT_SECRET_USER);
        assert!(
            set_machine_identity(&MachineIdentity::new("cid-1", "csecret-1")).is_err(),
            "a refused secret write fails the whole set"
        );
        assert!(
            fake_machine_identity() == (None, None),
            "no half identity is left behind"
        );
    }

    #[tokio::test]
    async fn a_failed_secret_write_over_an_old_identity_leaves_nothing() {
        let _guard = mock_keyring().await;
        set_machine_identity(&MachineIdentity::new("old-id", "old-secret"))
            .expect("the fake keyring stores both halves");
        refuse_fake_store(INFISICAL_CLIENT_SECRET_USER);
        assert!(
            set_machine_identity(&MachineIdentity::new("new-id", "new-secret")).is_err(),
            "a refused secret write fails the whole set"
        );
        assert!(
            fake_machine_identity() == (None, None),
            "neither the new client ID nor the old secret survives (A-1)"
        );
        assert!(
            matches!(get_machine_identity(), Ok(None)),
            "what is left reads as no identity, never a half one"
        );
    }

    #[tokio::test]
    async fn clear_removes_both_halves() {
        let _guard = mock_keyring().await;
        set_machine_identity(&MachineIdentity::new("cid-1", "csecret-1"))
            .expect("the fake keyring stores both halves");
        clear_machine_identity().expect("clear");
        assert!(
            fake_machine_identity() == (None, None),
            "both halves are removed"
        );
        clear_machine_identity().expect("clearing twice is not an error");
    }

    #[tokio::test]
    async fn a_broken_keyring_is_an_error_never_none() {
        let _broken = mock_keyring_broken().await;
        let identity = MachineIdentity::new("cid-1", "csecret-1");
        let results = [
            ("get_machine_identity", get_machine_identity().map(|_| ())),
            ("set_machine_identity", set_machine_identity(&identity)),
            ("clear_machine_identity", clear_machine_identity()),
            ("get_infisical_url", get_infisical_url().map(|_| ())),
            (
                "set_infisical_url",
                set_infisical_url("https://infisical.example"),
            ),
            ("clear_infisical_url", clear_infisical_url()),
        ];
        for (call, result) in results {
            let text = result
                .err()
                .unwrap_or_else(|| panic!("{call} answers a broken keyring with an error"))
                .to_string();
            assert!(
                text.contains(BROKEN_KEYRING),
                "{call} reports the keyring's own failure"
            );
            assert!(
                !text.contains("csecret-1"),
                "{call} never carries the client secret"
            );
        }
    }

    #[tokio::test]
    async fn refuse_store_touches_only_the_named_user() {
        let _guard = mock_keyring().await;
        refuse_fake_store(INFISICAL_CLIENT_SECRET_USER);
        set_infisical_url("https://infisical.example")
            .expect("only the client secret's store is refused");
        assert_eq!(
            get_infisical_url().expect("read"),
            Some("https://infisical.example".to_owned())
        );
    }
}
