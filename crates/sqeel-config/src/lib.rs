//! Config loading for sqeel.
//!
//! Wraps [`hjkl_config::AppConfig`] to provide path resolution and
//! deep-merge loading for sqeel's `~/.config/sqeel/config.toml`.
//!
//! # Usage
//!
//! ```no_run
//! use sqeel_config::load_main_config;
//!
//! let cfg = load_main_config().unwrap();
//! println!("{}", cfg.editor.lsp_binary);
//! ```
//!
//! Missing file → bundled defaults. Never writes to disk.

mod password;
pub mod pgpass;
pub use password::{
    KEYRING_WAITING,
    PasswordStorage,
    delete_keyring_entry,
    keyring_available,
    keyring_call,
    keyring_password,
    mask_connection_name,
    mask_url_password,
    set_keyring_unavailable,
    set_keyring_wait_hook,
    split_url_password,
    url_names_user,
    url_with_password,
};
pub use pgpass::{
    PgpassEntry,
    load_pgpass,
    load_pgpass_from,
};

use std::path::{
    Path,
    PathBuf,
};
use std::sync::atomic::{
    AtomicU64,
    Ordering,
};

use hjkl_config::{
    AppConfig,
    Validate,
    ValidationError,
    ensure_non_empty_str,
    ensure_non_zero,
};
use password::store_in_keyring;
use serde::{
    Deserialize,
    Serialize,
};

/// Modal keybinding scheme for the SQL panes, parsed from the config's
/// `keybindings` key ("vim" or "emacs" / "vscode").
///
/// hjkl 0.41 dropped the non-vim disciplines (`Editor::new` no longer takes a
/// mode), so every editor is vim — the non-vim strings parse for config
/// compatibility and behave as `Vim`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeybindingMode {
    #[default]
    Vim,
    /// Any other string ("emacs", "vscode", …). Parses for config
    /// compatibility; hjkl only ships the vim discipline.
    #[serde(other)]
    Other,
}

/// Bundled default config — the single source of truth for default values.
/// User overrides are deep-merged on top via [`hjkl_config::load_layered_from`].
pub const DEFAULTS_TOML: &str = include_str!("config.toml");

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MainConfig {
    pub editor: EditorConfig,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EditorConfig {
    pub keybindings: KeybindingMode,
    pub lsp_binary: String,
    pub mouse_scroll_lines: usize,
    pub leader_key: char,
    /// Whether `Ctrl+Shift+Enter` (run-all) stops on the first query error.
    pub stop_on_error: bool,
    /// Seconds before cached schema data (databases / tables / columns) is
    /// considered stale and re-fetched in the background. `0` disables TTL.
    pub schema_ttl_secs: u64,
    /// Highlight the row where the cursor sits (vim's `cursorline`). Can be
    /// toggled at runtime via `:set cursorline` / `:set nocursorline`.
    /// Default `false`.
    pub cursorline: bool,
    /// Highlight the column where the cursor sits (vim's `cursorcolumn`). Can
    /// be toggled at runtime via `:set cursorcolumn` / `:set nocursorcolumn`.
    /// Default `false`.
    pub cursorcolumn: bool,
    /// Automatically prompt the user to install `sqls` via `hjkl-anvil` when
    /// it is not found on `$PATH`. When `true` (default), a toast-with-instruction
    /// appears on launch suggesting `:Anvil install sqls`. When `false`, only a
    /// status-line banner is shown; no prompt, no network call.
    #[serde(default = "default_lsp_auto_install")]
    pub lsp_auto_install: bool,
    /// Ask for a y/N confirm before running a destructive statement:
    /// `UPDATE` / `DELETE` with no top-level `WHERE`, `DROP`, `TRUNCATE`.
    /// Default `true`. Set `false` to dispatch everything unprompted.
    #[serde(default = "default_confirm_destructive")]
    pub confirm_destructive: bool,
    /// Auto-append ` LIMIT <n>` to bare SELECT / WITH statements that
    /// don't limit themselves (LIMIT / FETCH / TOP). `0` disables.
    /// Default `100`.
    #[serde(default = "default_row_limit")]
    pub default_row_limit: usize,
}

fn default_row_limit() -> usize {
    100
}

fn default_lsp_auto_install() -> bool {
    true
}

fn default_confirm_destructive() -> bool {
    true
}

impl Default for MainConfig {
    /// Parses the bundled [`DEFAULTS_TOML`]. Panics if the bundled file is
    /// malformed — that's a build-time bug caught by [`tests::defaults_parse`].
    fn default() -> Self {
        toml::from_str(DEFAULTS_TOML)
            .expect("bundled sqeel-config/src/config.toml is invalid; build-time bug")
    }
}

impl AppConfig for MainConfig {
    const APPLICATION: &'static str = "sqeel";
}

impl Validate for MainConfig {
    type Error = ValidationError;

    fn validate(&self) -> Result<(), Self::Error> {
        ensure_non_empty_str(&self.editor.lsp_binary, "editor.lsp_binary")?;
        ensure_non_zero(self.editor.mouse_scroll_lines, "editor.mouse_scroll_lines")?;
        // leader_key is a `char` — multi-char and empty leaders are
        // already rejected at parse time by serde's char deserializer
        // (TOML strings of length != 1 fail to convert to `char`). No
        // additional validation needed here.
        Ok(())
    }
}

/// Process-wide override for the config dir, set by `--sandbox` so
/// dev-mode runs don't touch the user's real `~/.config/sqeel/`.
/// `None` (the default) falls back to [`hjkl_config::config_dir`] keyed
/// off the [`AppConfig`] impl on [`MainConfig`].
static CONFIG_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Install a sandbox config dir. Idempotent — first call wins.
/// Subsequent calls are silently ignored so a misconfigured caller
/// can't surprise the user mid-run by repointing the dir.
pub fn set_config_dir_override(path: PathBuf) {
    let _ = CONFIG_DIR_OVERRIDE.set(path);
}

/// Resolve the sqeel config root. Sandbox override (set via
/// [`set_config_dir_override`] from `--sandbox`) wins; otherwise routes
/// through [`hjkl_config::config_dir`] which is XDG-everywhere:
///
/// - Linux/macOS/Windows: `$XDG_CONFIG_HOME/sqeel`
///   (default `~/.config/sqeel` on every platform)
pub fn config_dir() -> Option<PathBuf> {
    if let Some(p) = CONFIG_DIR_OVERRIDE.get() {
        return Some(p.clone());
    }
    hjkl_config::config_dir(MainConfig::APPLICATION).ok()
}

/// Resolve the directory holding per-connection TOML records,
/// `<config_dir>/conns`.
fn conns_dir() -> anyhow::Result<PathBuf> {
    Ok(config_dir()
        .ok_or_else(|| anyhow::anyhow!("cannot determine config dir"))?
        .join("conns"))
}

/// Load + validate `MainConfig`.
///
/// Defaults are bundled into the binary via [`DEFAULTS_TOML`]; the user
/// file at `<config_dir>/config.toml` is **deep-merged** on top
/// (only overridden fields need to appear there). Unknown keys are
/// rejected. Validation is run on the merged result and surfaces
/// out-of-range values (empty `lsp_binary`, zero `mouse_scroll_lines`).
/// Multi-char or empty `leader_key` is caught at parse time by serde's
/// `char` deserializer (TOML strings of length != 1 fail to convert).
///
/// Missing user file → bundled defaults only. **Never writes to disk** —
/// callers that want to scaffold a starter config can use
/// [`hjkl_config::write_default`] explicitly.
pub fn load_main_config() -> anyhow::Result<MainConfig> {
    let cfg = match config_dir() {
        Some(dir) => {
            let path = dir.join("config.toml");
            if path.exists() {
                hjkl_config::load_layered_from::<MainConfig>(DEFAULTS_TOML, &path)?
            } else {
                MainConfig::default()
            }
        }
        None => MainConfig::default(),
    };
    cfg.validate().map_err(|e| anyhow::anyhow!(e))?;
    Ok(cfg)
}

/// TLS certificate verification mode for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsVerifyMode {
    /// Full hostname + certificate-chain verification (the default).
    #[default]
    Full,
    /// Accept any certificate — suitable for self-signed / dev endpoints.
    Skip,
}

/// Optional TLS settings for a connection.
///
/// All fields are optional. An absent `[tls]` block leaves TLS to the URL's own
/// parameters and the driver's default, which encrypts if the server offers to
/// and verifies nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct TlsConfig {
    /// Path to a PEM-encoded CA root certificate to trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<PathBuf>,
    /// Path to a PEM-encoded client certificate for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cert: Option<PathBuf>,
    /// Path to the PEM-encoded private key matching `client_cert`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_key: Option<PathBuf>,
    /// Certificate verification mode. `None` is [`TlsVerifyMode::Full`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_mode: Option<TlsVerifyMode>,
}

/// Per-connection TOML record stored under `<config_dir>/conns/<name>.toml`.
///
/// The `name` field is derived from the filename at load time and is never
/// written to the TOML file (hence `skip_serializing`).
#[derive(Deserialize, Serialize, Clone)]
pub struct ConnectionConfig {
    pub url: String,
    /// Derived from filename at load time; not present in the .toml file itself.
    #[serde(default, skip_serializing)]
    pub name: String,
    /// Optional TLS configuration block. Absent → driver defaults apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsConfig>,
}

/// The URL can hold a password, so it is masked.
impl std::fmt::Debug for ConnectionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionConfig")
            .field("url", &mask_url_password(&self.url))
            .field("name", &self.name)
            .field("tls", &self.tls)
            .finish()
    }
}

/// Result of attempting to migrate a connection's password to the OS keyring.
#[derive(Debug, PartialEq, Eq)]
pub enum MigrationResult {
    /// The password is in the keyring and was read back; the TOML has none.
    Migrated,
    /// The connection URL had no inline password — nothing to migrate.
    NoPassword,
    /// The keyring did not take the password; the file is unchanged. Says why.
    KeyringFailed(String),
}

/// The name and path of every file in `<config_dir>/conns/*.toml`.
fn connection_paths() -> anyhow::Result<Vec<(String, PathBuf)>> {
    let conns_dir = conns_dir()?;

    if !conns_dir.exists() {
        return Ok(vec![]);
    }

    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&conns_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();
            paths.push((name, path));
        }
    }
    Ok(paths)
}

/// The names of the saved connections, those whose files do not parse included.
pub fn connection_names() -> anyhow::Result<Vec<String>> {
    Ok(connection_paths()?
        .into_iter()
        .map(|(name, _)| name)
        .collect())
}

/// Load all connections from `<config_dir>/conns/*.toml` as written, without
/// asking the keyring.
///
/// Returns an empty `Vec` if the directory does not exist yet. Each file's
/// stem (e.g. `prod` from `prod.toml`) becomes `ConnectionConfig::name`. The
/// second value holds one warning, for the user, per file that could not be
/// read; the other files are still loaded.
pub fn load_connection_files() -> anyhow::Result<(Vec<ConnectionConfig>, Vec<String>)> {
    let mut conns = Vec::new();
    let mut warnings = Vec::new();
    for (name, path) in connection_paths()? {
        match read_connection(&path) {
            Ok(mut conn) => {
                conn.name = name;
                conns.push(conn);
            }
            Err(e) => warnings.push(e.to_string()),
        }
    }
    Ok((conns, warnings))
}

/// [`load_connection_files`], with passwords from the keyring.
///
/// For each connection whose URL names a user and has no inline password, the
/// keyring is queried; if an entry exists the password is spliced into the URL
/// before returning. A keyring failure leaves the URL as-is and adds a warning.
pub fn load_connections() -> anyhow::Result<(Vec<ConnectionConfig>, Vec<String>)> {
    load_connections_for(None)
}

/// [`load_connections`] for a run that uses only the connection `only`: the
/// keyring is asked about no other, and once that one's file has been read
/// nothing is said about the others. `None` stands for every connection.
pub fn load_connections_for(
    only: Option<&str>,
) -> anyhow::Result<(Vec<ConnectionConfig>, Vec<String>)> {
    let (mut conns, mut warnings) = load_connection_files()?;
    if conns.iter().any(|c| Some(c.name.as_str()) == only) {
        warnings.clear();
    }
    let wanted = conns
        .iter_mut()
        .filter(|c| only.is_none_or(|name| c.name == name))
        // Only a URL that names a user and has no inline password is looked up.
        .filter(|c| split_url_password(&c.url).1.is_none() && url_names_user(&c.url));
    let mut unread = Vec::new();
    let mut why = String::new();
    for conn in wanted {
        match keyring_password(&conn.name) {
            Ok(Some(pw)) => {
                if let Some(url) = url_with_password(&conn.url, &pw) {
                    conn.url = url;
                }
            }
            Ok(None) => {}
            Err(reason) => {
                unread.push(format!("`{}`", conn.name));
                why = reason;
            }
        }
    }
    if !unread.is_empty() {
        warnings.push(format!(
            "No password was read from the keyring for {}: {why}",
            unread.join(", ")
        ));
    }
    Ok((conns, warnings))
}

/// Read one connection file. A parse error is reported without the source line
/// a TOML error quotes, which can hold the password.
fn read_connection(path: &Path) -> anyhow::Result<ConnectionConfig> {
    let content = std::fs::read_to_string(path)?;
    toml::from_str(&content).map_err(|e: toml::de::Error| {
        anyhow::anyhow!(
            "invalid connection file {}: {}",
            path.display(),
            e.message()
        )
    })
}

/// Save a connection to `<config_dir>/conns/<name>.toml`.
///
/// `name` must contain only alphanumeric characters, `-`, or `_`.
/// The directory is created if it does not exist.
///
/// The password is `password` when non-empty, else the one inline in `url`. It
/// is stored in the OS keyring under `("sqeel", name)` and read back, and only
/// then left out of the file. Otherwise (no keyring, a failed write or
/// read-back, or a URL naming no user, which [`load_connections`] would not
/// look up) it is written inside the URL in the owner-only connection file. The
/// returned [`PasswordStorage`] says which, so the caller can tell the user.
///
/// A password for a URL with no place for one (no host, or a SQLite or DuckDB
/// file) is an error, and nothing is written.
///
/// With no password at all, `url` is written as given and the keyring is left
/// alone.
///
/// When `tls` is `Some`, the TLS configuration is serialised into the
/// `[tls]` block of the TOML file. `None` means no TLS override: the URL's
/// parameters and the driver's default apply.
pub fn save_connection(
    name: &str,
    url: &str,
    password: Option<&str>,
    tls: Option<&TlsConfig>,
) -> anyhow::Result<PasswordStorage> {
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("Connection name may only contain letters, digits, - and _");
    }

    let conns_dir = conns_dir()?;
    let path = conns_dir.join(format!("{name}.toml"));

    // An explicit password wins over one already inline in the URL.
    let (url_no_pw, inline_pw) = split_url_password(url);
    let (file_url, storage) = match password.filter(|p| !p.is_empty()).or(inline_pw.as_deref()) {
        None => (url.to_string(), PasswordStorage::NoPassword),
        Some(pw) => {
            let with_pw = url_with_password(&url_no_pw, pw).ok_or_else(|| {
                anyhow::anyhow!("This URL cannot hold a password: add a host or clear it")
            })?;
            match store_in_keyring(name, &url_no_pw, pw) {
                Ok(()) => (url_no_pw, PasswordStorage::Keyring),
                Err(reason) => (
                    with_pw,
                    PasswordStorage::File {
                        path: path.clone(),
                        reason,
                    },
                ),
            }
        }
    };

    std::fs::create_dir_all(&conns_dir)?;
    let conn = ConnectionConfig {
        url: file_url,
        name: String::new(),
        tls: tls.cloned(),
    };
    let content = toml::to_string(&conn)?;
    write_private(&path, content.as_bytes())?;
    Ok(storage)
}

/// [`save_connection`] under a new `name`, then remove `original`.
///
/// With `password` `None` and none in `url`, the password the keyring holds for
/// `original` moves with the connection; `Some("")` leaves it behind. The
/// `Some` returned beside the storage is a warning for the user: a password may
/// still be under `original` in the keyring.
///
/// Names differing only in case are refused: they share a file on macOS and
/// Windows, so removing the old one would remove the new one.
pub fn rename_connection(
    original: &str,
    name: &str,
    url: &str,
    password: Option<&str>,
    tls: Option<&TlsConfig>,
) -> anyhow::Result<(PasswordStorage, Option<String>)> {
    if original.to_lowercase() == name.to_lowercase() {
        anyhow::bail!("Rename to another name first to change only its case");
    }
    let mut carried = None;
    let mut unread = None;
    if password.is_none()
        && split_url_password(url).1.is_none()
        && url_with_password(url, "probe").is_some()
    {
        match keyring_password(original) {
            Ok(found) => carried = found,
            Err(reason) => unread = Some(reason),
        }
    }
    let storage = save_connection(name, url, carried.as_deref().or(password), tls)?;
    let removed = match unread {
        // Keep the entry: deleting what could not be copied would lose it.
        Some(reason) => remove_connection_file(original).map(|had_user| {
            had_user.then(|| {
                format!(
                    "Any password the keyring holds for `{original}` was not moved to `{name}` and is still there: {reason}"
                )
            })
        }),
        None => delete_connection(original),
    };
    // The new connection is saved: an error from here would have the rename
    // tried again, and refused because the name is now taken.
    let warning = removed.unwrap_or_else(|e| {
        Some(format!(
            "`{original}` could not be removed and is still saved: {e}"
        ))
    });
    Ok((storage, warning))
}

/// Write `content` to `path` owner-only (0600 on Unix). Connection files can
/// hold a plaintext password (the keyring-fallback path), and
/// `std::fs::write` defaults to 0644 under the 0755 config dir.
///
/// The content goes to a new file beside `path`, which is then renamed over it,
/// so a write that fails part way leaves the old content. A symlink is
/// followed; one that points nowhere is replaced by the file. Where no new file
/// can be made or renamed over `path` (a read-only directory, a bind mount) it
/// is written in place, as is something that is not a regular file (a device, a
/// pipe). Any other failure leaves `path` as it was.
///
/// Shared with sqeel-core: re-exported there as
/// `sqeel_core::persistence::write_private` and used for state files
/// (queries, results) that can also hold sensitive data.
pub fn write_private(path: &std::path::Path, content: &[u8]) -> anyhow::Result<()> {
    use std::io::Write as _;
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if std::fs::metadata(&target).is_ok_and(|m| !m.is_file()) {
        std::fs::write(&target, content)?;
        return Ok(());
    }
    let file_name = target
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("not a file path: {}", target.display()))?;
    let temporary = target.with_file_name(format!(
        ".{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match private_options().create_new(true).open(&temporary) {
        Ok(file) => file,
        Err(e) if cannot_replace(&e) => return write_in_place(&target, content),
        Err(e) => return Err(e.into()),
    };
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        // The write's own error is the one to report.
        let _ = std::fs::remove_file(&temporary);
        return Err(e.into());
    }
    match std::fs::rename(&temporary, &target) {
        Ok(()) => Ok(()),
        Err(e) => after_failed_rename(e, &temporary, &target, content),
    }
}

/// Whether `error`, from making the file that would replace another or from
/// renaming it over that one, says it cannot be done there, rather than that
/// writing is failing: writing in place truncates, and would lose what the file
/// holds if it failed too.
fn cannot_replace(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::ResourceBusy
            | ErrorKind::CrossesDevices
            | ErrorKind::InvalidFilename
    )
}

/// The rest of [`write_private`] once `temporary`, which holds `content`, could
/// not be renamed over `target`.
fn after_failed_rename(
    error: std::io::Error,
    temporary: &std::path::Path,
    target: &std::path::Path,
    content: &[u8],
) -> anyhow::Result<()> {
    if !cannot_replace(&error) {
        // The rename's own error is the one to report.
        let _ = std::fs::remove_file(temporary);
        return Err(error.into());
    }
    write_in_place(target, content).map_err(|e| {
        anyhow::anyhow!(
            "{} could not be written ({e}); the complete new content is in {}",
            target.display(),
            temporary.display()
        )
    })?;
    // The content is where it belongs; a leftover file is owner-only.
    let _ = std::fs::remove_file(temporary);
    Ok(())
}

/// How [`write_private`] opens a file: for writing, owner-only if it is new.
fn private_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// [`write_private`] for a file that cannot be replaced: rewrite it as it is.
fn write_in_place(path: &std::path::Path, content: &[u8]) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut file = private_options().create(true).truncate(false).open(path)?;
    // Restricted before it holds the content: a file that was there keeps its
    // mode unless it is changed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.set_len(0)?;
    file.write_all(content)?;
    Ok(())
}

/// Attempt to migrate an existing connection's inline password to the OS keyring.
///
/// Reads the current TOML for `name`, checks whether the URL has an inline
/// password, and if so:
/// 1. Writes the password to the keyring and reads it back.
/// 2. Overwrites the TOML file with the password-stripped URL.
///
/// Returns [`MigrationResult`] to indicate what happened. The connection file
/// is never modified unless the password was read back.
pub fn migrate_connection_to_keyring(name: &str) -> anyhow::Result<MigrationResult> {
    let path = conns_dir()?.join(format!("{name}.toml"));
    let conn = read_connection(&path)?;
    let (url_no_pw, pw) = split_url_password(&conn.url);
    let Some(pw) = pw else {
        return Ok(MigrationResult::NoPassword);
    };
    if let Err(reason) = store_in_keyring(name, &url_no_pw, &pw) {
        return Ok(MigrationResult::KeyringFailed(reason));
    }
    // The keyring has it — overwrite TOML with the password-stripped URL,
    // preserving any existing TLS configuration.
    let updated = ConnectionConfig {
        url: url_no_pw,
        name: String::new(),
        tls: conn.tls,
    };
    let updated_content = toml::to_string(&updated)?;
    write_private(&path, updated_content.as_bytes())?;
    Ok(MigrationResult::Migrated)
}

/// Remove `<config_dir>/conns/<name>.toml` if it exists. Returns whether the
/// keyring could be holding its password: the URL named a user, or the file
/// could not be read to tell.
fn remove_connection_file(name: &str) -> anyhow::Result<bool> {
    let path = conns_dir()?.join(format!("{name}.toml"));
    let had_user = read_connection(&path)
        .map(|c| url_names_user(&c.url))
        .unwrap_or(true);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(had_user)
}

/// Remove `<config_dir>/conns/<name>.toml` if it exists.
/// Also cleans up any keyring entry for `name`.
///
/// The `Some` value is a warning for the user: the keyring entry could not be
/// removed, so a password saved there is still there.
pub fn delete_connection(name: &str) -> anyhow::Result<Option<String>> {
    let had_user = remove_connection_file(name)?;
    Ok(match delete_keyring_entry(name) {
        Err(e) if had_user => Some(e.to_string()),
        _ => None,
    })
}

/// Install the `keyring-core` mock store as the process-wide default.
/// What is written under a name starting with `forgets` cannot be read back,
/// one starting with `unordered` is read back only on the thread that wrote it,
/// and a call for one starting with `hangs` never returns.
///
/// Call this **once** at the top of any test module that exercises keyring
/// paths. The mock store is in-process and leaves the user's real OS keyring
/// untouched. Uses a `Once` guard so repeated calls across parallel test
/// threads are safe.
#[cfg(test)]
pub fn install_mock_keyring() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let store = keyring_core::mock::Store::new().expect("mock keyring store creation failed");
        keyring_core::set_default_store(std::sync::Arc::new(TestStore(store)));
    });
}

#[cfg(test)]
use keyring_core::api::CredentialStoreApi;

#[cfg(test)]
struct TestStore(std::sync::Arc<keyring_core::mock::Store>);

#[cfg(test)]
impl CredentialStoreApi for TestStore {
    fn vendor(&self) -> String {
        self.0.vendor()
    }

    fn id(&self) -> String {
        self.0.id()
    }

    fn build(
        &self,
        service: &str,
        user: &str,
        modifiers: Option<&std::collections::HashMap<&str, &str>>,
    ) -> keyring_core::Result<keyring_core::Entry> {
        if user.starts_with("forgets") {
            return Ok(keyring_core::Entry::new_with_credential(
                std::sync::Arc::new(Forgetful),
            ));
        }
        if user.starts_with("unordered") {
            return Ok(keyring_core::Entry::new_with_credential(
                std::sync::Arc::new(Unordered),
            ));
        }
        if user.starts_with("hangs") {
            return Ok(keyring_core::Entry::new_with_credential(
                std::sync::Arc::new(Hanging),
            ));
        }
        self.0.build(service, user, modifiers)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A credential that accepts a password and then has none.
#[cfg(test)]
#[derive(Debug)]
struct Forgetful;

#[cfg(test)]
impl keyring_core::api::CredentialApi for Forgetful {
    fn set_secret(&self, _: &[u8]) -> keyring_core::Result<()> {
        Ok(())
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        Err(keyring_core::Error::NoEntry)
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        Err(keyring_core::Error::NoEntry)
    }

    fn get_credential(
        &self,
    ) -> keyring_core::Result<Option<std::sync::Arc<keyring_core::Credential>>> {
        Err(keyring_core::Error::NoEntry)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The thread that wrote the [`Unordered`] credential, and what it wrote.
#[cfg(test)]
static UNORDERED: std::sync::Mutex<Option<(std::thread::ThreadId, Vec<u8>)>> =
    std::sync::Mutex::new(None);

/// A credential as the Windows store keeps one: a read on another thread than
/// the write's may not see it yet.
#[cfg(test)]
#[derive(Debug)]
struct Unordered;

#[cfg(test)]
impl keyring_core::api::CredentialApi for Unordered {
    fn set_secret(&self, secret: &[u8]) -> keyring_core::Result<()> {
        *UNORDERED.lock().unwrap() = Some((std::thread::current().id(), secret.to_vec()));
        Ok(())
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        match &*UNORDERED.lock().unwrap() {
            Some((writer, secret)) if *writer == std::thread::current().id() => Ok(secret.clone()),
            _ => Err(keyring_core::Error::NoEntry),
        }
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        Err(keyring_core::Error::NoEntry)
    }

    fn get_credential(
        &self,
    ) -> keyring_core::Result<Option<std::sync::Arc<keyring_core::Credential>>> {
        Err(keyring_core::Error::NoEntry)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A credential behind an unlock prompt nobody answers.
#[cfg(test)]
#[derive(Debug)]
struct Hanging;

#[cfg(test)]
impl Hanging {
    fn wait<T>() -> keyring_core::Result<T> {
        std::thread::sleep(std::time::Duration::from_secs(3600));
        Err(keyring_core::Error::NoEntry)
    }
}

#[cfg(test)]
impl keyring_core::api::CredentialApi for Hanging {
    fn set_secret(&self, _: &[u8]) -> keyring_core::Result<()> {
        Self::wait()
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        Self::wait()
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        Self::wait()
    }

    fn get_credential(
        &self,
    ) -> keyring_core::Result<Option<std::sync::Arc<keyring_core::Credential>>> {
        Self::wait()
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// Build-time check: the bundled defaults must parse into `MainConfig`.
    /// If this fails, `MainConfig::default()` would panic at runtime.
    #[test]
    fn defaults_parse() {
        let cfg: MainConfig =
            toml::from_str(DEFAULTS_TOML).expect("bundled config.toml must parse");
        assert_eq!(cfg.editor.keybindings, KeybindingMode::Vim);
        assert_eq!(cfg.editor.lsp_binary, "sqls");
        assert_eq!(cfg.editor.mouse_scroll_lines, 3);
        assert_eq!(cfg.editor.leader_key, ' ');
        assert!(cfg.editor.stop_on_error);
        assert_eq!(cfg.editor.schema_ttl_secs, 300);
        assert!(!cfg.editor.cursorline);
        assert!(!cfg.editor.cursorcolumn);
        assert!(cfg.editor.lsp_auto_install);
    }

    #[test]
    fn defaults_match_default_impl() {
        let parsed: MainConfig = toml::from_str(DEFAULTS_TOML).unwrap();
        let dflt = MainConfig::default();
        assert_eq!(parsed.editor.keybindings, dflt.editor.keybindings);
        assert_eq!(parsed.editor.lsp_binary, dflt.editor.lsp_binary);
        assert_eq!(parsed.editor.leader_key, dflt.editor.leader_key);
    }

    #[test]
    fn defaults_pass_validation() {
        MainConfig::default()
            .validate()
            .expect("bundled defaults must validate");
    }

    #[test]
    fn default_config_has_vim_bindings() {
        let config = MainConfig::default();
        assert_eq!(config.editor.keybindings, KeybindingMode::Vim);
    }

    #[test]
    fn default_config_has_sqls_lsp() {
        let config = MainConfig::default();
        assert_eq!(config.editor.lsp_binary, "sqls");
    }

    /// Partial user TOML over bundled defaults: only overridden fields appear
    /// in the user file; unspecified fields keep their bundled value.
    #[test]
    fn user_partial_override_keeps_defaults() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(
            f,
            "[editor]\nlsp_binary = \"/opt/sqls\"\nmouse_scroll_lines = 5"
        )
        .unwrap();
        let cfg: MainConfig = hjkl_config::load_layered_from(DEFAULTS_TOML, f.path()).unwrap();
        // User overrides took effect:
        assert_eq!(cfg.editor.lsp_binary, "/opt/sqls");
        assert_eq!(cfg.editor.mouse_scroll_lines, 5);
        // Non-overridden fields retain bundled values:
        assert_eq!(cfg.editor.keybindings, KeybindingMode::Vim);
        assert_eq!(cfg.editor.leader_key, ' ');
        assert!(cfg.editor.stop_on_error);
        assert_eq!(cfg.editor.schema_ttl_secs, 300);
    }

    #[test]
    fn user_unknown_key_is_rejected() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "[editor]\nbogus = 1").unwrap();
        let err =
            hjkl_config::load_layered_from::<MainConfig>(DEFAULTS_TOML, f.path()).unwrap_err();
        assert!(matches!(err, hjkl_config::ConfigError::Invalid { .. }));
    }

    #[test]
    fn validate_rejects_zero_mouse_scroll_lines() {
        let mut cfg = MainConfig::default();
        cfg.editor.mouse_scroll_lines = 0;
        let err = cfg.validate().unwrap_err();
        assert_eq!(err.field, "editor.mouse_scroll_lines");
    }

    #[test]
    fn validate_rejects_empty_lsp_binary() {
        let mut cfg = MainConfig::default();
        cfg.editor.lsp_binary = String::new();
        let err = cfg.validate().unwrap_err();
        assert_eq!(err.field, "editor.lsp_binary");
    }

    /// Multi-char leader strings must be rejected at parse time — serde's
    /// `char` deserializer fails on TOML strings of length != 1. This
    /// pins the contract: users who write `leader_key = "ab"` get a
    /// `ConfigError::Invalid` instead of a silently truncated leader.
    #[test]
    fn parse_rejects_multi_char_leader_key() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "[editor]\nleader_key = \"ab\"").unwrap();
        let err =
            hjkl_config::load_layered_from::<MainConfig>(DEFAULTS_TOML, f.path()).unwrap_err();
        assert!(matches!(err, hjkl_config::ConfigError::Invalid { .. }));
    }

    #[test]
    fn parse_rejects_empty_leader_key() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "[editor]\nleader_key = \"\"").unwrap();
        let err =
            hjkl_config::load_layered_from::<MainConfig>(DEFAULTS_TOML, f.path()).unwrap_err();
        assert!(matches!(err, hjkl_config::ConfigError::Invalid { .. }));
    }

    #[test]
    fn parse_accepts_unicode_single_char_leader_key() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "[editor]\nleader_key = \"α\"").unwrap();
        let cfg: MainConfig = hjkl_config::load_layered_from(DEFAULTS_TOML, f.path()).unwrap();
        assert_eq!(cfg.editor.leader_key, 'α');
    }

    #[test]
    fn connection_config_parse() {
        let conn: ConnectionConfig = toml::from_str(
            r#"
url = "mysql://user:pass@localhost/mydb"
name = "local"
"#,
        )
        .unwrap();
        assert_eq!(conn.url, "mysql://user:pass@localhost/mydb");
    }

    /// Serialize the tests that read and write connection files, and hand
    /// each one the shared config dir with an empty `conns/`.
    ///
    /// `set_config_dir_override` is first-call-wins for the whole process,
    /// so these tests cannot each bring their own tempdir: under
    /// `cargo test` they share one process, and every test but the first
    /// would write into the first one's dir, deleted once it returns.
    fn lock_conns_dir() -> (std::sync::MutexGuard<'static, ()>, &'static std::path::Path) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = DIR
            .get_or_init(|| {
                let dir = tempfile::tempdir().expect("config tempdir");
                set_config_dir_override(dir.path().to_path_buf());
                dir
            })
            .path();
        assert_eq!(
            config_dir().as_deref(),
            Some(dir),
            "config dir override was set elsewhere first"
        );
        let conns = dir.join("conns");
        if conns.exists() {
            std::fs::remove_dir_all(&conns).expect("reset conns dir");
        }
        (guard, dir)
    }

    /// Test save/load/delete round-trip for connection files, keyring
    /// included.
    #[test]
    fn connection_filesystem_roundtrip() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        // --- basic save + load roundtrip (no password) ---
        save_connection("test_db", "postgres://localhost/test", None, None).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join("conns").join("test_db.toml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "connection file must be owner-only");
        }
        let conns = load_connections().unwrap().0;
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].name, "test_db");
        assert_eq!(conns[0].url, "postgres://localhost/test");

        // --- delete removes the file ---
        save_connection("to_delete", "sqlite::memory:", None, None).unwrap();
        assert_eq!(load_connections().unwrap().0.len(), 2);
        delete_connection("to_delete").unwrap();
        assert_eq!(load_connections().unwrap().0.len(), 1);

        // --- save with password strips URL and stores in keyring ---
        save_connection(
            "kr_test",
            "postgres://alice@dbhost/mydb",
            Some("s3cret"),
            None,
        )
        .unwrap();
        // TOML must not contain the password.
        let toml_content = std::fs::read_to_string(dir.join("conns").join("kr_test.toml")).unwrap();
        assert!(
            !toml_content.contains("s3cret"),
            "TOML should not contain plaintext password; got: {toml_content}"
        );
        // load splices the keyring password back into the URL.
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "kr_test").unwrap();
        assert!(
            conn.url.contains("s3cret"),
            "loaded URL should contain spliced password; got: {}",
            conn.url
        );

        // --- save without explicit password, URL has no password: unchanged ---
        save_connection("no_pw", "sqlite::memory:", None, None).unwrap();
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "no_pw").unwrap();
        assert_eq!(conn.url, "sqlite::memory:");

        // --- load splices keyring password for manually-created file ---
        let conns_dir = dir.join("conns");
        std::fs::write(
            conns_dir.join("splice_test.toml"),
            "url = \"mysql://user@dbhost/db\"\n",
        )
        .unwrap();
        let entry = keyring_core::Entry::new("sqeel", "splice_test").unwrap();
        entry.set_password("secretpw").unwrap();
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "splice_test").unwrap();
        assert!(
            conn.url.contains("secretpw"),
            "URL should have spliced password; got: {}",
            conn.url
        );

        // --- migrate_connection_to_keyring moves inline password ---
        std::fs::write(
            conns_dir.join("migrate_me.toml"),
            "url = \"postgres://bob:hunter2@dbhost/db\"\n",
        )
        .unwrap();
        let result = migrate_connection_to_keyring("migrate_me").unwrap();
        assert_eq!(result, MigrationResult::Migrated);
        let toml_content = std::fs::read_to_string(conns_dir.join("migrate_me.toml")).unwrap();
        assert!(
            !toml_content.contains("hunter2"),
            "TOML should not contain password after migration; got: {toml_content}"
        );
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "migrate_me").unwrap();
        assert!(
            conn.url.contains("hunter2"),
            "loaded URL should have spliced password; got: {}",
            conn.url
        );

        // --- migrate returns NoPassword when no inline password ---
        std::fs::write(
            conns_dir.join("no_pw_conn.toml"),
            "url = \"postgres://bob@dbhost/db\"\n",
        )
        .unwrap();
        let result = migrate_connection_to_keyring("no_pw_conn").unwrap();
        assert_eq!(result, MigrationResult::NoPassword);

        // --- delete_connection cleans keyring entry ---
        save_connection("del_kr", "mysql://user@host/db", Some("topsecret"), None).unwrap();
        let entry = keyring_core::Entry::new("sqeel", "del_kr").unwrap();
        assert_eq!(entry.get_password().unwrap(), "topsecret");
        delete_connection("del_kr").unwrap();
        assert!(
            matches!(entry.get_password(), Err(keyring_core::Error::NoEntry)),
            "keyring entry should be deleted after delete_connection"
        );
    }

    /// Make the next keyring call for `name` fail, as a locked or absent
    /// keyring does.
    fn fail_next_keyring_call(name: &str) {
        let entry = keyring_core::Entry::new("sqeel", name).unwrap();
        let cred: &keyring_core::mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(keyring_core::Error::NoStorageAccess("locked".into()));
    }

    fn conn_file(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join("conns").join(format!("{name}.toml"))).unwrap()
    }

    #[test]
    fn a_password_is_read_back_on_the_thread_that_wrote_it() {
        install_mock_keyring();
        let (_guard, _dir) = lock_conns_dir();

        let storage = save_connection(
            "unordered",
            "postgres://alice@dbhost/db",
            Some("s3cret"),
            None,
        )
        .unwrap();

        assert_eq!(storage, PasswordStorage::Keyring);
    }

    #[test]
    fn a_run_that_uses_one_connection_asks_about_and_warns_of_no_other() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();
        for name in ["only_this", "only_other"] {
            save_connection(name, "postgres://alice@dbhost/db", Some("s3cret"), None).unwrap();
        }
        std::fs::write(dir.join("conns").join("only_broken.toml"), "url = ").unwrap();
        fail_next_keyring_call("only_other");

        let (conns, warnings) = load_connections_for(Some("only_this")).unwrap();

        assert!(warnings.is_empty(), "{warnings:?}");
        let url = |name: &str| conns.iter().find(|c| c.name == name).unwrap().url.clone();
        assert!(url("only_this").contains(":s3cret@"));
        assert!(!url("only_other").contains("s3cret"));

        // A name that was not read keeps the warnings: one of them may say why.
        let (_, warnings) = load_connections_for(Some("only_broken")).unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn a_rename_that_cannot_remove_the_original_says_so() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();
        // A directory where the file should be cannot be removed as one.
        std::fs::create_dir_all(dir.join("conns").join("stuck.toml")).unwrap();

        let (_, warning) = rename_connection(
            "stuck",
            "moved",
            "postgres://alice@dbhost/db",
            Some("s3cret"),
            None,
        )
        .unwrap();

        let warning = warning.expect("a warning");
        assert!(
            warning.contains("`stuck` could not be removed"),
            "{warning}"
        );
        assert!(dir.join("conns").join("moved.toml").is_file());
    }

    #[test]
    fn a_keyring_call_that_is_slow_to_answer_is_reported() {
        use std::sync::atomic::AtomicUsize;
        static REPORTED: AtomicUsize = AtomicUsize::new(0);
        install_mock_keyring();
        // Longer than a call goes unanswered before it is reported.
        password::set_keyring_timeout(std::time::Duration::from_millis(1500));
        set_keyring_wait_hook(Some(|| {
            REPORTED.fetch_add(1, Ordering::Relaxed);
        }));

        delete_keyring_entry("answers_at_once").unwrap();
        assert_eq!(REPORTED.load(Ordering::Relaxed), 0);

        assert!(delete_keyring_entry("hangs_reported").is_err());
        assert_eq!(REPORTED.load(Ordering::Relaxed), 1);

        // Nothing is waited for once the store is given up on.
        assert!(delete_keyring_entry("answers_at_once").is_err());
        assert_eq!(REPORTED.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_file_is_left_alone_when_its_replacement_cannot_be_made() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.toml");
        std::fs::write(&path, "old").unwrap();
        // Take the names the temporary file could get: the error that follows
        // is not one that writing in place gets round.
        for sequence in 0..1000 {
            let name = format!(".kept.toml.{}.{sequence}.tmp", std::process::id());
            std::fs::write(dir.path().join(name), "").unwrap();
        }

        assert!(write_private(&path, b"new").is_err());

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    }

    #[test]
    fn a_failed_rename_keeps_the_new_content_until_it_is_written() {
        use std::io::{
            Error,
            ErrorKind,
        };
        let dir = tempfile::tempdir().unwrap();
        let temporary = dir.path().join("new.tmp");
        let target = dir.path().join("target.toml");
        let unwritable = dir.path().join("missing").join("target.toml");
        let refused = || Error::from(ErrorKind::PermissionDenied);

        std::fs::write(&temporary, "new").unwrap();
        let err = after_failed_rename(refused(), &temporary, &unwritable, b"new").unwrap_err();
        assert!(
            err.to_string().contains(&temporary.display().to_string()),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "new");

        after_failed_rename(refused(), &temporary, &target, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!temporary.exists());

        std::fs::write(&temporary, "newer").unwrap();
        let full = Error::from(ErrorKind::StorageFull);
        assert!(after_failed_rename(full, &temporary, &target, b"newer").is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!temporary.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_a_directory_that_takes_no_new_one_is_still_written() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.sql");
        std::fs::write(&path, "old").unwrap();
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.path(), mode(0o500)).unwrap();

        let written = write_private(&path, b"new");

        std::fs::set_permissions(dir.path(), mode(0o700)).unwrap();
        written.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let kept = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(kept & 0o777, 0o600);
    }

    #[test]
    fn a_password_the_keyring_refuses_is_kept_in_the_file() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        fail_next_keyring_call("refused");
        let storage = save_connection(
            "refused",
            "postgres://alice@dbhost/db",
            Some("s3cret"),
            None,
        )
        .unwrap();

        let PasswordStorage::File { path, reason } = storage else {
            panic!("expected the file fallback, got {storage:?}");
        };
        assert_eq!(path, dir.join("conns").join("refused.toml"));
        assert!(reason.contains("locked"), "{reason}");
        assert!(!reason.contains("s3cret"), "{reason}");
        let content = conn_file(dir, "refused");
        assert!(content.contains("alice:s3cret@dbhost"), "{content}");
    }

    #[test]
    fn a_password_that_cannot_be_read_back_is_not_removed() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        let storage = save_connection(
            "forgets_save",
            "postgres://alice@dbhost/db",
            Some("s3cret"),
            None,
        )
        .unwrap();
        assert!(matches!(storage, PasswordStorage::File { .. }));
        assert!(conn_file(dir, "forgets_save").contains("s3cret"));

        let original = "url = \"postgres://bob:hunter2@dbhost/db\"\n";
        std::fs::write(dir.join("conns").join("forgets_migrate.toml"), original).unwrap();
        let result = migrate_connection_to_keyring("forgets_migrate").unwrap();
        let MigrationResult::KeyringFailed(reason) = result else {
            panic!("expected a failure, got {result:?}");
        };
        assert!(!reason.contains("hunter2"), "{reason}");
        assert_eq!(conn_file(dir, "forgets_migrate"), original);
    }

    #[test]
    fn a_password_for_a_url_naming_no_user_stays_in_the_file() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        let storage =
            save_connection("userless", "postgres://dbhost/db", Some("s3cret"), None).unwrap();

        assert!(matches!(storage, PasswordStorage::File { .. }));
        assert!(conn_file(dir, "userless").contains(":s3cret@dbhost"));
    }

    #[test]
    fn a_password_for_a_file_database_is_refused_not_dropped() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        let err = save_connection("filedb", "sqlite::memory:", Some("s3cret"), None).unwrap_err();

        assert!(!err.to_string().contains("s3cret"), "{err}");
        assert!(!dir.join("conns").join("filedb.toml").exists());
    }

    #[test]
    fn renaming_moves_a_password_only_the_keyring_holds() {
        install_mock_keyring();
        let (_guard, _dir) = lock_conns_dir();
        save_connection("move_from", "mysql://user@host/db", Some("topsecret"), None).unwrap();

        let (storage, warning) =
            rename_connection("move_from", "move_to", "mysql://user@host/db", None, None).unwrap();

        assert_eq!(storage, PasswordStorage::Keyring);
        assert_eq!(warning, None);
        assert_eq!(keyring_password("move_to").unwrap().unwrap(), "topsecret");
        assert_eq!(keyring_password("move_from").unwrap(), None);
    }

    #[test]
    fn renaming_keeps_a_keyring_entry_it_cannot_read() {
        install_mock_keyring();
        let (_guard, _dir) = lock_conns_dir();
        save_connection(
            "stuck_from",
            "mysql://user@host/db",
            Some("topsecret"),
            None,
        )
        .unwrap();

        fail_next_keyring_call("stuck_from");
        let (_, warning) =
            rename_connection("stuck_from", "stuck_to", "mysql://user@host/db", None, None)
                .unwrap();

        let warning = warning.expect("the user must be told");
        assert!(warning.contains("stuck_from"), "{warning}");
        assert_eq!(
            keyring_password("stuck_from").unwrap().unwrap(),
            "topsecret"
        );
    }

    #[test]
    fn renaming_to_another_case_keeps_the_connection() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();
        save_connection("cased", "mysql://user@host/db", Some("topsecret"), None).unwrap();

        rename_connection("cased", "Cased", "mysql://user@host/db", None, None).unwrap_err();

        assert!(dir.join("conns").join("cased.toml").exists());
        assert_eq!(keyring_password("cased").unwrap().unwrap(), "topsecret");
    }

    #[test]
    fn deleting_says_when_the_keyring_entry_stays() {
        install_mock_keyring();
        let (_guard, _dir) = lock_conns_dir();
        save_connection("left", "mysql://user@host/db", Some("topsecret"), None).unwrap();

        fail_next_keyring_call("left");
        let warning = delete_connection("left")
            .unwrap()
            .expect("the user must be told");

        assert!(warning.contains("left"), "{warning}");
        assert!(!warning.contains("topsecret"), "{warning}");
    }

    #[test]
    fn a_broken_connection_file_is_reported_and_the_rest_load() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();
        save_connection("good", "sqlite::memory:", None, None).unwrap();
        std::fs::write(
            dir.join("conns").join("broken.toml"),
            "url = \"postgres://bob:hunter2@dbhost/db\n",
        )
        .unwrap();

        let (conns, warnings) = load_connections().unwrap();

        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].name, "good");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("broken.toml"), "{warnings:?}");
        assert!(!warnings[0].contains("hunter2"), "{warnings:?}");
    }

    #[test]
    fn a_keyring_failure_on_load_is_reported() {
        install_mock_keyring();
        let (_guard, _dir) = lock_conns_dir();
        save_connection(
            "locked_load",
            "mysql://user@host/db",
            Some("topsecret"),
            None,
        )
        .unwrap();

        fail_next_keyring_call("locked_load");
        let (conns, warnings) = load_connections().unwrap();

        assert_eq!(conns[0].url, "mysql://user@host/db");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("locked_load"), "{warnings:?}");
        assert!(warnings[0].contains("platform storage"), "{warnings:?}");
    }

    #[test]
    fn a_keyring_that_never_answers_times_out_and_is_left_alone() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();
        password::set_keyring_timeout(std::time::Duration::from_millis(50));

        let storage = save_connection(
            "hangs_save",
            "postgres://alice@dbhost/db",
            Some("s3cret"),
            None,
        )
        .unwrap();
        let PasswordStorage::File { reason, .. } = storage else {
            panic!("expected the file fallback, got {storage:?}");
        };
        assert!(reason.contains("no answer in time"), "{reason}");
        assert!(conn_file(dir, "hangs_save").contains("alice:s3cret@dbhost"));

        // A store that would answer is not asked any more.
        let original = "url = \"postgres://bob:hunter2@dbhost/db\"\n";
        std::fs::write(dir.join("conns").join("after_hang.toml"), original).unwrap();
        let result = migrate_connection_to_keyring("after_hang").unwrap();
        assert!(matches!(result, MigrationResult::KeyringFailed(_)));
        assert_eq!(conn_file(dir, "after_hang"), original);
        let entry = keyring_core::Entry::new("sqeel", "after_hang").unwrap();
        assert!(matches!(
            entry.get_password(),
            Err(keyring_core::Error::NoEntry)
        ));
    }

    /// A file open for reading keeps the old content: the new one replaces the
    /// file instead of truncating it.
    #[cfg(unix)]
    #[test]
    fn write_private_replaces_the_file_and_follows_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.toml");
        let link = dir.path().join("link.toml");
        write_private(&real, b"old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let reader = std::fs::File::open(&real).unwrap();

        write_private(&link, b"new").unwrap();

        assert_eq!(std::io::read_to_string(reader).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn debug_output_holds_no_password() {
        let conn = ConnectionConfig {
            url: "postgres://bob:hunter2@dbhost/db".to_string(),
            name: "prod".to_string(),
            tls: None,
        };
        let shown = format!("{conn:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("bob:***@dbhost"), "{shown}");
    }

    #[test]
    fn inline_password_roundtrip_percent_decodes() {
        install_mock_keyring();
        let (_guard, dir) = lock_conns_dir();

        // Password needing URL-encoding (`@`) supplied inline in the URL.
        // The keyring must hold the DECODED form, or the load-time splice
        // double-encodes (`p%40ss` → `p%2540ss`) and sqlx decodes to a
        // literal `%40` string → auth failure.
        save_connection("pct", "postgres://alice:p%40ss@dbhost/db", None, None).unwrap();
        let entry = keyring_core::Entry::new("sqeel", "pct").unwrap();
        assert_eq!(
            entry.get_password().unwrap(),
            "p@ss",
            "keyring must store the decoded password"
        );

        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "pct").unwrap();
        assert_eq!(
            conn.url, "postgres://alice:p%40ss@dbhost/db",
            "spliced URL must be singly-encoded; got: {}",
            conn.url
        );

        // A second save/load cycle must not accumulate encoding.
        save_connection("pct", &conn.url, None, None).unwrap();
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "pct").unwrap();
        assert_eq!(conn.url, "postgres://alice:p%40ss@dbhost/db");

        // Migration path decodes the inline password too.
        std::fs::write(
            dir.join("conns").join("migrate_pct.toml"),
            "url = \"postgres://bob:p%40ss@dbhost/db\"\n",
        )
        .unwrap();
        let result = migrate_connection_to_keyring("migrate_pct").unwrap();
        assert_eq!(result, MigrationResult::Migrated);
        let entry = keyring_core::Entry::new("sqeel", "migrate_pct").unwrap();
        assert_eq!(entry.get_password().unwrap(), "p@ss");
        let conns = load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "migrate_pct").unwrap();
        assert_eq!(conn.url, "postgres://bob:p%40ss@dbhost/db");
    }

    #[test]
    fn save_connection_rejects_invalid_name() {
        install_mock_keyring();
        // Validation fires before any FS access, so no config dir override needed.
        let err = save_connection("bad name!", "postgres://localhost/x", None, None).unwrap_err();
        assert!(err.to_string().contains("letters, digits"));
    }

    /// cursorline defaults to false.
    #[test]
    fn default_cursorline_is_false() {
        let cfg = MainConfig::default();
        assert!(!cfg.editor.cursorline);
    }

    /// cursorcolumn defaults to false.
    #[test]
    fn default_cursorcolumn_is_false() {
        let cfg = MainConfig::default();
        assert!(!cfg.editor.cursorcolumn);
    }

    /// lsp_auto_install defaults to true.
    #[test]
    fn default_lsp_auto_install_is_true() {
        let cfg = MainConfig::default();
        assert!(cfg.editor.lsp_auto_install);
    }

    /// lsp_auto_install can be disabled via user TOML.
    #[test]
    fn lsp_auto_install_user_override_false() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut f, b"[editor]\nlsp_auto_install = false\n").unwrap();
        let cfg: MainConfig = hjkl_config::load_layered_from(DEFAULTS_TOML, f.path()).unwrap();
        assert!(!cfg.editor.lsp_auto_install);
    }

    /// cursorline / cursorcolumn can be enabled via user TOML.
    #[test]
    fn cursorline_cursorcolumn_user_override() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(
            &mut f,
            b"[editor]\ncursorline = true\ncursorcolumn = true\n",
        )
        .unwrap();
        let cfg: MainConfig = hjkl_config::load_layered_from(DEFAULTS_TOML, f.path()).unwrap();
        assert!(cfg.editor.cursorline);
        assert!(cfg.editor.cursorcolumn);
    }

    /// All four TLS fields survive a serialize → deserialize round-trip.
    #[test]
    fn tls_config_round_trip() {
        let conn = ConnectionConfig {
            url: "postgres://localhost/mydb".to_string(),
            name: String::new(),
            tls: Some(TlsConfig {
                ca_cert: Some(PathBuf::from("/etc/ssl/ca.pem")),
                client_cert: Some(PathBuf::from("/etc/ssl/client.crt")),
                client_key: Some(PathBuf::from("/etc/ssl/client.key")),
                verify_mode: Some(TlsVerifyMode::Full),
            }),
        };
        let toml_str = toml::to_string(&conn).unwrap();
        let back: ConnectionConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(conn.url, back.url);
        assert_eq!(conn.tls, back.tls);
    }

    /// When `tls` is `None` the serialized TOML must not contain a `[tls]` table.
    #[test]
    fn tls_config_omitted_when_absent() {
        let conn = ConnectionConfig {
            url: "postgres://localhost/mydb".to_string(),
            name: String::new(),
            tls: None,
        };
        let toml_str = toml::to_string(&conn).unwrap();
        assert!(
            !toml_str.contains("[tls]"),
            "TOML should have no [tls] section; got:\n{toml_str}"
        );
    }

    /// `TlsVerifyMode` serializes to the expected lowercase strings.
    #[test]
    fn tls_verify_mode_serde() {
        #[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
        struct Wrapper {
            mode: TlsVerifyMode,
        }
        let full_str = toml::to_string(&Wrapper {
            mode: TlsVerifyMode::Full,
        })
        .unwrap();
        assert!(
            full_str.contains("\"full\""),
            "expected 'full', got: {full_str}"
        );

        let skip_str = toml::to_string(&Wrapper {
            mode: TlsVerifyMode::Skip,
        })
        .unwrap();
        assert!(
            skip_str.contains("\"skip\""),
            "expected 'skip', got: {skip_str}"
        );

        // Round-trip both variants.
        let back_full: Wrapper = toml::from_str(&full_str).unwrap();
        assert_eq!(back_full.mode, TlsVerifyMode::Full);
        let back_skip: Wrapper = toml::from_str(&skip_str).unwrap();
        assert_eq!(back_skip.mode, TlsVerifyMode::Skip);
    }

    /// A `[tls]` block with only `ca_cert` set must round-trip cleanly;
    /// the other three fields stay `None`.
    #[test]
    fn tls_partial_config() {
        let toml_str = r#"
url = "postgres://localhost/mydb"

[tls]
ca_cert = "/etc/ssl/ca.pem"
"#;
        let conn: ConnectionConfig = toml::from_str(toml_str).unwrap();
        let tls = conn.tls.as_ref().expect("tls block must be present");
        assert_eq!(tls.ca_cert, Some(PathBuf::from("/etc/ssl/ca.pem")));
        assert!(tls.client_cert.is_none());
        assert!(tls.client_key.is_none());
        assert!(tls.verify_mode.is_none());

        // Re-serialize and parse again — stable round-trip.
        let back: ConnectionConfig = toml::from_str(&toml::to_string(&conn).unwrap()).unwrap();
        assert_eq!(conn.tls, back.tls);
    }
}
