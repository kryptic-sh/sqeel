//! LSP adapter: thin wrapper over [`hjkl_lsp::LspManager`].
//! Public surface (LspClient, LspWriter, LspEvent, Diagnostic, write_sqls_config) unchanged.

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{
        AtomicI64,
        Ordering,
    },
};

use anyhow::Context;
use hjkl_lsp::{
    BufferId,
    LspConfig,
    LspEvent as HjklLspEvent,
    LspManager,
    ServerConfig,
};
use lsp_types::*;
use serde_json::Value;
use sqeel_config::{
    TlsConfig,
    split_url_password,
};
use sqlx::mysql::MySqlSslMode;
use sqlx::postgres::PgSslMode;
use tokio::sync::mpsc;

static ID: AtomicI64 = AtomicI64::new(1);
fn next_id() -> i64 {
    ID.fetch_add(1, Ordering::SeqCst)
}

// ── sqeel-specific config writer ─────────────────────────────────────────────

/// Write a `sqls` config file for a connection: its URL and `[tls]` table.
///
/// The file is created with `O_CREAT|O_EXCL` and 0600 permissions applied
/// atomically at creation (Unix), under a per-process-unique name. A local
/// attacker who pre-plants the old predictable
/// `sqeel-sqls-config-<pid>.yml` name — as a symlink, or a leftover file
/// from a recycled PID — can no longer redirect the write through their
/// link or observe a plaintext window: a colliding name is skipped for the
/// next one instead of being followed. The caller must keep the file until
/// the sqls child has read it (startup) and should remove it once that
/// server is gone.
///
/// # Errors
///
/// For an unsupported URL, a failed write, or a connection whose check of the
/// server `sqls` cannot make. No file is written then, so the password does not
/// reach `sqls`.
pub fn write_sqls_config(url: &str, tls: Option<&TlsConfig>) -> anyhow::Result<PathBuf> {
    let (driver, dsn) = sqls_driver_and_dsn(url, tls)?;
    // A JSON string is a YAML double-quoted scalar, whatever a password holds.
    let dsn = serde_json::to_string(&dsn)?;
    let yaml = format!(
        "lowercaseKeywords: false\nconnections:\n  - alias: sqeel\n    driver: {driver}\n    dataSourceName: {dsn}\n"
    );
    let dir = std::env::temp_dir();
    let mut attempt = 0u32;
    loop {
        let path = dir.join(format!(
            "sqeel-sqls-config-{}-{attempt}.yml",
            std::process::id()
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // Owner-only from the first byte: the file carries credentials.
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut f) => {
                use std::io::Write as _;
                f.write_all(yaml.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 64 => {
                attempt += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn sqls_driver_and_dsn(
    url: &str,
    tls: Option<&TlsConfig>,
) -> anyhow::Result<(&'static str, String)> {
    if url.starts_with("mysql://") || url.starts_with("mariadb://") {
        Ok(("mysql", mysql_dsn(url, tls)?))
    } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        Ok(("postgresql", postgres_dsn(url, tls)?))
    } else if url.starts_with("sqlite:") {
        let path = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("sqlite:"))
            .unwrap_or("");
        Ok(("sqlite3", path.to_string()))
    } else {
        anyhow::bail!("unsupported URL scheme for sqls config: {url}")
    }
}

/// The DSN of the Go MySQL driver `sqls` uses. It splits at the last `/`, at
/// the last `@` before that and at the first `:` of what comes before the `@`,
/// and takes the user and password as written; versions differ on whether the
/// database name is percent-decoded. So all go in decoded, and a user, database
/// or socket path that would move a split or read differently is refused: no
/// part of the password can end up in the host.
fn mysql_dsn(url: &str, tls: Option<&TlsConfig>) -> anyhow::Result<String> {
    let options = crate::tls::mysql_options(url, tls)?;
    let (user, host) = (options.get_username(), options.get_host());
    let database = options.get_database().unwrap_or("");
    // sqlx dials a socket in place of the host, so `sqls` does too.
    let address = match options.get_socket() {
        Some(path) => format!("unix({})", path.display()),
        None => format!("tcp({host}:{})", options.get_port()),
    };
    anyhow::ensure!(
        !user.contains(':') && !database.contains(['/', '?', '%']) && !address.contains('@'),
        "this MySQL URL has no form the Go driver reads"
    );
    let userinfo = match split_url_password(url).1 {
        Some(password) => format!("{user}:{password}@"),
        None => format!("{user}@"),
    };
    let tls = mysql_dsn_tls(options.get_ssl_mode(), url, tls)?;
    Ok(format!("{userinfo}{address}/{database}?tls={tls}"))
}

/// `sqls` cannot be given a connection to be checked against a CA file.
#[derive(Debug)]
pub(crate) struct CaFileRefused;

impl std::fmt::Display for CaFileRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "not given this MySQL connection, as it cannot check the server against a CA file",
        )
    }
}

impl std::error::Error for CaFileRefused {}

/// The `tls` option of the Go MySQL driver for `mode`. A DSN cannot name a CA
/// file, so a check against one cannot be passed on.
fn mysql_dsn_tls(
    mode: MySqlSslMode,
    url: &str,
    tls: Option<&TlsConfig>,
) -> anyhow::Result<&'static str> {
    Ok(match mode {
        MySqlSslMode::Disabled => "false",
        MySqlSslMode::Preferred => "preferred",
        MySqlSslMode::Required => "skip-verify",
        // `true` checks the chain and the host name, so it is at least what
        // `VerifyCa` asks.
        MySqlSslMode::VerifyCa | MySqlSslMode::VerifyIdentity => {
            let ca = crate::tls::certificate_file(
                tls.and_then(|t| t.ca_cert.as_deref()),
                &url::Url::parse(url)?,
                crate::tls::MYSQL_CA_PARAMS,
            );
            if ca.is_some() {
                return Err(CaFileRefused.into());
            }
            "true"
        }
    })
}

/// `url` with its TLS parameters rewritten into the ones the Go PostgreSQL
/// driver of `sqls` reads, the `[tls]` table included. That driver would send
/// sqlx's other spellings to the server as settings, and not act on them.
fn postgres_dsn(url: &str, tls: Option<&TlsConfig>) -> anyhow::Result<String> {
    use crate::tls::{
        CERT_PARAMS as CERT,
        KEY_PARAMS as KEY,
        PG_CA_PARAMS as CA,
    };

    let (mode, verifies) = match crate::tls::pg_options(url, tls)?.get_ssl_mode() {
        PgSslMode::Disable => ("disable", false),
        PgSslMode::Allow => ("allow", false),
        PgSslMode::Prefer => ("prefer", false),
        PgSslMode::Require => ("require", false),
        PgSslMode::VerifyCa => ("verify-ca", true),
        PgSslMode::VerifyFull => ("verify-full", true),
    };
    let mut dsn = url::Url::parse(url)?;
    // In `require` mode a CA file would have the Go driver add a check.
    let ca = verifies
        .then(|| crate::tls::certificate_file(tls.and_then(|t| t.ca_cert.as_deref()), &dsn, CA))
        .flatten();
    let cert = crate::tls::certificate_file(tls.and_then(|t| t.client_cert.as_deref()), &dsn, CERT);
    let key = crate::tls::certificate_file(tls.and_then(|t| t.client_key.as_deref()), &dsn, KEY);
    let kept: Vec<(String, String)> = dsn
        .query_pairs()
        .into_owned()
        .filter(|(name, _)| {
            let name = name.as_str();
            !["sslmode", "ssl-mode"].contains(&name)
                && ![CA, CERT, KEY].iter().any(|keys| keys.contains(&name))
        })
        .collect();
    let mut query = dsn.query_pairs_mut();
    query
        .clear()
        .extend_pairs(kept)
        .append_pair("sslmode", mode);
    for (name, file) in [("sslrootcert", ca), ("sslcert", cert), ("sslkey", key)] {
        if let Some(file) = file {
            query.append_pair(name, &file);
        }
    }
    drop(query);
    Ok(dsn.into())
}

// ── Domain types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub message: String,
    pub severity: DiagnosticSeverity,
}

#[derive(Debug)]
pub enum LspEvent {
    /// Diagnostics for the document at `uri` (as published by the server).
    /// Consumers must match the uri against the document they're rendering —
    /// a publish can arrive after the active document changed.
    Diagnostics(String, Vec<Diagnostic>),
    Completion(i64, Vec<String>),
    Hover(i64, String),
    Definition(i64, String, u32, u32),
    SignatureHelp(i64, String),
}

// ── Adapter ───────────────────────────────────────────────────────────────────

struct Inner {
    manager: LspManager,
    /// One LSP document per distinct uri (per sqeel tab). Allocated on
    /// first open/change so callers never juggle raw [`BufferId`]s.
    docs: std::sync::Mutex<std::collections::HashMap<String, BufferId>>,
    next_doc: std::sync::atomic::AtomicU64,
}

impl Inner {
    /// Full-text-sync the document at `uri`, attaching it first (didOpen)
    /// when this is the first time the uri is seen.
    fn sync_document(&self, uri: &Uri, text: &str) {
        let doc = self.doc_for(uri, text);
        self.manager.notify_change(doc, Arc::new(text.to_string()));
    }

    /// Resolve (or lazily attach) the LSP document for `uri`. New documents
    /// are attached with `initial_text` so the server sees a proper didOpen.
    fn doc_for(&self, uri: &Uri, initial_text: &str) -> BufferId {
        let mut docs = self.docs.lock().unwrap();
        if let Some(id) = docs.get(uri.as_str()) {
            return *id;
        }
        let id = self
            .next_doc
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst) as BufferId;
        self.manager.attach_buffer(
            id,
            &uri_to_path(uri),
            "sql",
            Arc::new(initial_text.to_string()),
        );
        docs.insert(uri.as_str().to_string(), id);
        id
    }
}

pub struct LspClient {
    inner: Arc<Inner>,
    pub events: mpsc::Receiver<LspEvent>,
}

impl LspClient {
    pub async fn start(
        binary: &str,
        _root_uri: Option<Uri>,
        args: &[String],
    ) -> anyhow::Result<Self> {
        // Probe binary availability early (matches old behaviour).
        std::process::Command::new(binary)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|mut c| {
                let _ = c.kill();
            })
            .with_context(|| format!("failed to spawn LSP: {binary}"))?;

        let mut servers = std::collections::HashMap::new();
        servers.insert(
            "sql".to_string(),
            ServerConfig {
                command: binary.to_string(),
                args: args.to_vec(),
                root_markers: vec![],
                shutdown_idle_after_secs: 0,
                initialization_options: None,
            },
        );
        let config = LspConfig {
            enabled: true,
            servers,
        };
        let manager = LspManager::spawn(config);
        let inner = Arc::new(Inner {
            manager,
            docs: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_doc: std::sync::atomic::AtomicU64::new(1),
        });
        let (evt_tx, evt_rx) = mpsc::channel::<LspEvent>(64);
        let mgr_ref = Arc::clone(&inner);
        std::thread::Builder::new()
            .name("sqeel-lsp-bridge".to_string())
            .spawn(move || bridge_loop(&mgr_ref.manager, evt_tx))
            .context("failed to spawn lsp bridge thread")?;
        Ok(Self {
            inner,
            events: evt_rx,
        })
    }

    /// Open (or re-sync) the document at `uri`. First call for a uri sends
    /// a didOpen with `text`; subsequent calls full-text-sync it.
    pub async fn open_document(&mut self, uri: Uri, text: &str) -> anyhow::Result<()> {
        let already_open = self.inner.docs.lock().unwrap().contains_key(uri.as_str());
        if already_open {
            self.inner.sync_document(&uri, text);
        } else {
            self.inner.doc_for(&uri, text);
        }
        Ok(())
    }

    pub async fn change_document(&mut self, uri: Uri, text: &str) -> anyhow::Result<()> {
        self.writer().change_document(uri, text).await
    }

    /// Close the LSP document for `uri` — didClose on the server side —
    /// and forget its id. No-op when the uri was never opened. Call when
    /// the owning tab is renamed (old uri) or deleted, so the server
    /// doesn't accumulate orphaned documents.
    pub fn close_document(&self, uri: &Uri) {
        if let Some(id) = self.inner.docs.lock().unwrap().remove(uri.as_str()) {
            self.inner.manager.detach_buffer(id);
        }
    }

    pub async fn shutdown(&mut self) {
        // LspManager::Drop sends ShutdownAll; explicit shutdown requires ownership.
        // kill_on_drop equivalent: the Inner drop triggers ShutdownAll.
    }

    pub fn writer(&self) -> LspWriter {
        LspWriter {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[derive(Clone)]
pub struct LspWriter {
    inner: Arc<Inner>,
}

impl LspWriter {
    pub async fn change_document(&self, uri: Uri, text: &str) -> anyhow::Result<()> {
        self.inner.sync_document(&uri, text);
        Ok(())
    }

    fn request(&self, uri: &Uri, method: &str, line: u32, col: u32) -> i64 {
        let id = next_id();
        let doc = self.inner.doc_for(uri, "");
        self.inner.manager.send_request(
            id,
            doc,
            method,
            serde_json::json!({
                "textDocument": { "uri": uri.as_str() },
                "position": { "line": line, "character": col }
            }),
        );
        id
    }

    pub fn request_completion(&self, uri: Uri, line: u32, col: u32) -> i64 {
        self.request(&uri, "textDocument/completion", line, col)
    }

    pub fn request_definition(&self, uri: Uri, line: u32, col: u32) -> i64 {
        self.request(&uri, "textDocument/definition", line, col)
    }

    pub fn request_hover(&self, uri: Uri, line: u32, col: u32) -> i64 {
        self.request(&uri, "textDocument/hover", line, col)
    }

    pub fn request_signature_help(&self, uri: Uri, line: u32, col: u32) -> i64 {
        self.request(&uri, "textDocument/signatureHelp", line, col)
    }
}

// ── Bridge ────────────────────────────────────────────────────────────────────

/// Forward the server's events until the [`LspClient`] is dropped. The caller
/// holds the manager for this loop, so only its end lets the server go.
fn bridge_loop(manager: &LspManager, tx: mpsc::Sender<LspEvent>) {
    while !tx.is_closed() {
        match manager.try_recv_event() {
            Some(evt) => {
                if let Some(e) = translate_event(evt)
                    && tx.blocking_send(e).is_err()
                {
                    break;
                }
            }
            // 10 ms: 10× fewer syscalls than 1 ms, still well under a UI frame
            // budget (~16 ms for 60 Hz). The upstream LspManager only exposes
            // try_recv_event(), so polling is the only option here.
            None => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
}

fn translate_event(evt: HjklLspEvent) -> Option<LspEvent> {
    match evt {
        HjklLspEvent::Notification { method, params, .. }
            if method == "textDocument/publishDiagnostics" =>
        {
            let p: lsp_types::PublishDiagnosticsParams = serde_json::from_value(params).ok()?;
            Some(LspEvent::Diagnostics(
                p.uri.to_string(),
                p.diagnostics
                    .into_iter()
                    .map(|d| Diagnostic {
                        line: d.range.start.line,
                        col: d.range.start.character,
                        end_line: d.range.end.line,
                        end_col: d.range.end.character,
                        message: d.message,
                        severity: d.severity.unwrap_or(DiagnosticSeverity::ERROR),
                    })
                    .collect(),
            ))
        }
        HjklLspEvent::Response {
            request_id,
            result: Ok(value),
        } => translate_response(request_id, value),
        _ => None,
    }
}

/// Append one line to the `SQEEL_DEBUG_HL_DUMP` file when that env var is set
/// (its value is the dump path). A no-op when unset; I/O errors are swallowed —
/// this is a debug aid and must never affect the app.
fn lsp_debug_dump(msg: &str) {
    let Ok(path) = std::env::var("SQEEL_DEBUG_HL_DUMP") else {
        return;
    };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

fn translate_response(id: i64, result: Value) -> Option<LspEvent> {
    if let Ok(def) = serde_json::from_value::<GotoDefinitionResponse>(result.clone()) {
        let loc = match def {
            GotoDefinitionResponse::Scalar(l) => Some((l.uri, l.range.start)),
            GotoDefinitionResponse::Array(mut v) => v.pop().map(|l| (l.uri, l.range.start)),
            GotoDefinitionResponse::Link(mut v) => v
                .pop()
                .map(|l| (l.target_uri, l.target_selection_range.start)),
        };
        if let Some((uri, pos)) = loc {
            return Some(LspEvent::Definition(
                id,
                uri.to_string(),
                pos.line,
                pos.character,
            ));
        }
    }
    if let Ok(hover) = serde_json::from_value::<Hover>(result.clone()) {
        lsp_debug_dump(&format!("### lsp hover response id={id}"));
        return hover_text_from_contents(&hover.contents).map(|t| LspEvent::Hover(id, t));
    }
    if let Ok(sig) = serde_json::from_value::<SignatureHelp>(result.clone())
        && let Some(text) = signature_help_text(&sig)
    {
        return Some(LspEvent::SignatureHelp(id, text));
    }
    if let Ok(list) = serde_json::from_value::<CompletionResponse>(result) {
        let items: Vec<String> = match list {
            CompletionResponse::Array(v) => v.into_iter().map(|i| i.label).collect(),
            CompletionResponse::List(l) => l.items.into_iter().map(|i| i.label).collect(),
        };
        return Some(LspEvent::Completion(id, items));
    }
    lsp_debug_dump(&format!("### lsp unroutable response id={id}"));
    None
}

/// Byte offset of the UTF-16 code-unit position `utf16` within `s` (LSP
/// expresses `ParameterLabel::LabelOffsets` in UTF-16 code units, per the
/// spec). Clamps to the end of the string for offsets past the end.
fn utf16_to_byte_offset(s: &str, utf16: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, c) in s.char_indices() {
        if units >= utf16 {
            return byte_idx;
        }
        units += c.len_utf16();
    }
    s.len()
}

fn signature_help_text(sig: &SignatureHelp) -> Option<String> {
    if sig.signatures.is_empty() {
        return None;
    }
    let idx = sig.active_signature.unwrap_or(0) as usize;
    let info = sig.signatures.get(idx).or_else(|| sig.signatures.first())?;
    let label = &info.label;
    if label.trim().is_empty() {
        return None;
    }
    // Resolve active parameter index: per-signature wins over top-level.
    let active_param = info
        .active_parameter
        .or(sig.active_parameter)
        .map(|n| n as usize);
    let text = if let Some(param_idx) = active_param
        && let Some(ref params) = info.parameters
        && let Some(param) = params.get(param_idx)
    {
        match &param.label {
            ParameterLabel::Simple(name) => {
                // Wrap the first occurrence of the param substring in `[…]`.
                if let Some(pos) = label.find(name.as_str()) {
                    let before = &label[..pos];
                    let after = &label[pos + name.len()..];
                    format!("{before}[{name}]{after}")
                } else {
                    label.clone()
                }
            }
            ParameterLabel::LabelOffsets([start, end]) => {
                let s = *start as usize;
                let e = *end as usize;
                if s <= e {
                    // LSP expresses these offsets in UTF-16 code units;
                    // convert to the UTF-8 byte boundaries they land on
                    // before slicing. The old code sliced at the raw
                    // offsets, panicking on any label with a multi-byte
                    // character before the active parameter.
                    let bs = utf16_to_byte_offset(label, s);
                    let be = utf16_to_byte_offset(label, e);
                    let param_slice = &label[bs..be];
                    let before = &label[..bs];
                    let after = &label[be..];
                    format!("{before}[{param_slice}]{after}")
                } else {
                    label.clone()
                }
            }
        }
    } else {
        label.clone()
    };
    Some(text)
}

fn hover_text_from_contents(contents: &HoverContents) -> Option<String> {
    fn ms(m: &MarkedString) -> String {
        match m {
            MarkedString::String(s) => s.clone(),
            MarkedString::LanguageString(ls) => ls.value.clone(),
        }
    }
    let text = match contents {
        HoverContents::Scalar(s) => ms(s),
        HoverContents::Array(items) => items.iter().map(ms).collect::<Vec<_>>().join("\n"),
        HoverContents::Markup(m) => m.value.clone(),
    };
    let t = text.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn uri_to_path(uri: &Uri) -> PathBuf {
    if let Ok(url) = url::Url::parse(uri.as_str())
        && let Ok(p) = url.to_file_path()
    {
        return p;
    }
    let s = uri.as_str();
    PathBuf::from(s.strip_prefix("file://").unwrap_or(s))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqls_driver_and_dsn_mysql() {
        let (driver, dsn) =
            super::sqls_driver_and_dsn("mysql://root:secret@localhost:3306/mydb", None).unwrap();
        assert_eq!(driver, "mysql");
        assert_eq!(dsn, "root:secret@tcp(localhost:3306)/mydb?tls=preferred");
    }

    #[test]
    fn sqls_driver_and_dsn_mariadb_aliased_to_mysql() {
        let (driver, dsn) =
            super::sqls_driver_and_dsn("mariadb://u:p@db.host:3307/shop", None).unwrap();
        assert_eq!(driver, "mysql");
        assert_eq!(dsn, "u:p@tcp(db.host:3307)/shop?tls=preferred");
    }

    #[test]
    fn sqls_driver_and_dsn_postgres_names_the_ssl_mode() {
        let (driver, dsn) = super::sqls_driver_and_dsn("postgres://u:p@h:5432/db", None).unwrap();
        assert_eq!(driver, "postgresql");
        assert_eq!(dsn, "postgres://u:p@h:5432/db?sslmode=prefer");
    }

    #[test]
    fn sqls_driver_and_dsn_sqlite_strips_scheme() {
        let (driver, dsn) = super::sqls_driver_and_dsn("sqlite:///tmp/foo.db", None).unwrap();
        assert_eq!(driver, "sqlite3");
        assert_eq!(dsn, "/tmp/foo.db");
    }

    #[test]
    fn sqls_driver_and_dsn_rejects_unknown_scheme() {
        assert!(super::sqls_driver_and_dsn("other://x", None).is_err());
    }

    fn tls_table(verify_mode: sqeel_config::TlsVerifyMode, ca: Option<&str>) -> TlsConfig {
        TlsConfig {
            ca_cert: ca.map(PathBuf::from),
            verify_mode: Some(verify_mode),
            ..TlsConfig::default()
        }
    }

    #[test]
    fn a_mysql_dsn_asks_the_go_driver_for_the_tls_of_the_connection() {
        use sqeel_config::TlsVerifyMode::{
            Full,
            Skip,
        };
        let option = |url: &str, tls: Option<&TlsConfig>| {
            let (_, dsn) = super::sqls_driver_and_dsn(url, tls).unwrap();
            dsn.split_once("?tls=").unwrap().1.to_string()
        };
        let url = "mysql://u:p@h/db";
        assert_eq!(option(url, Some(&tls_table(Full, None))), "true");
        assert_eq!(option(url, Some(&tls_table(Skip, None))), "skip-verify");
        assert_eq!(option("mysql://u:p@h?ssl-mode=disabled", None), "false");
        assert_eq!(
            option("mysql://u:p@h/db?ssl-mode=verify_identity", None),
            "true"
        );
        // A CA file that nothing is checked against is no reason to refuse.
        assert_eq!(
            option(url, Some(&tls_table(Skip, Some("ca.pem")))),
            "skip-verify"
        );
    }

    #[test]
    fn sqls_is_not_given_a_mysql_connection_that_needs_a_ca_file() {
        let full = tls_table(sqeel_config::TlsVerifyMode::Full, Some("ca.pem"));
        for (url, tls) in [
            ("mysql://u:s3cret@h/db", Some(&full)),
            (
                "mysql://u:s3cret@h/db?ssl-mode=verify_ca&ssl-ca=ca.pem",
                None,
            ),
        ] {
            let err = super::sqls_driver_and_dsn(url, tls)
                .unwrap_err()
                .to_string();
            assert!(err.contains("CA file"), "{err}");
            assert!(!err.contains("s3cret"), "{err}");
        }
    }

    /// The DSN is split at the last `@`: everything before it is the user and
    /// password, whatever they hold.
    #[test]
    fn a_mysql_password_reaches_the_go_driver_decoded_and_out_of_the_host() {
        let dsn = |url: &str| super::sqls_driver_and_dsn(url, None).unwrap().1;
        assert_eq!(
            dsn("mysql://us%40r:p%40ss%2F%3Aword@h/db"),
            "us@r:p@ss/:word@tcp(h:3306)/db?tls=preferred"
        );
        assert_eq!(
            dsn("mysql://u:pa@ss@h/db"),
            "u:pa@ss@tcp(h:3306)/db?tls=preferred"
        );
        assert_eq!(
            dsn("mysql://localhost/db"),
            "root@tcp(localhost:3306)/db?tls=preferred"
        );
        assert!(super::sqls_driver_and_dsn("mysql://a%3Ab:p@h/db", None).is_err());
        assert!(super::sqls_driver_and_dsn("mysql://u:p@h/a%2541", None).is_err());
    }

    #[test]
    fn a_mysql_socket_is_what_sqls_dials() {
        let dsn = |url: &str| super::sqls_driver_and_dsn(url, None);
        assert_eq!(
            dsn("mysql://u:p@h/db?socket=/run/mysqld.sock").unwrap().1,
            "u:p@unix(/run/mysqld.sock)/db?tls=preferred"
        );
        assert!(dsn("mysql://u:p@h/db?socket=/run/a@b.sock").is_err());
    }

    /// What holds the client's insides holds the server process, with the
    /// connection and password it was given.
    #[tokio::test]
    async fn a_dropped_client_lets_go_of_its_server() {
        // Any program that starts will do: this one lists its tests and exits.
        let program = std::env::current_exe().unwrap();
        let program = program.to_str().unwrap();
        let client = super::LspClient::start(program, None, &["--list".into()])
            .await
            .unwrap();
        let held = std::sync::Arc::downgrade(&client.inner);

        drop(client);

        let gone = async {
            while held.strong_count() > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), gone)
            .await
            .expect("the bridge thread ends with its client");
    }

    #[test]
    fn a_password_is_quoted_for_the_sqls_config() {
        let _guard = SQLS_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = write_sqls_config("mysql://u:a%22b%5Cc%0Ad@h/db", None).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let value = body
            .lines()
            .find_map(|line| line.strip_prefix("    dataSourceName: "))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<String>(value).unwrap(),
            "u:a\"b\\c\nd@tcp(h:3306)/db?tls=preferred"
        );
    }

    #[test]
    fn a_postgres_dsn_carries_the_tls_table() {
        let full = tls_table(sqeel_config::TlsVerifyMode::Full, Some("/pki/ca.pem"));
        let (_, dsn) = super::sqls_driver_and_dsn(
            "postgres://u:p@h/db?ssl-mode=disable&application_name=x&ssl-ca=old.pem",
            Some(&full),
        )
        .unwrap();
        assert_eq!(
            dsn,
            "postgres://u:p@h/db?application_name=x&sslmode=verify-full&sslrootcert=%2Fpki%2Fca.pem"
        );

        let skip = tls_table(sqeel_config::TlsVerifyMode::Skip, Some("/pki/ca.pem"));
        let (_, dsn) = super::sqls_driver_and_dsn("postgres://u:p@h/db", Some(&skip)).unwrap();
        assert_eq!(dsn, "postgres://u:p@h/db?sslmode=require");
    }

    /// `write_sqls_config` names its file after the process id, and
    /// `write_sqls_config_skips_preplanted_name` plants, then deletes, the
    /// first of those names. Under `cargo test` every test shares one pid,
    /// so the tests that write a config hold this lock to keep that one
    /// off a file another test is still reading.
    static SQLS_CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn write_sqls_config_writes_file() {
        let _guard = SQLS_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = write_sqls_config("mysql://u:p@host/db", None).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("driver: mysql"));
        assert!(body.contains("u:p@tcp(host:3306)/db"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "config must be owner-only from creation");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn write_sqls_config_skips_preplanted_name() {
        // A local attacker (or a recycled PID) holding the first candidate
        // name must not get the credentials written through their file or
        // symlink — the writer moves on to the next name.
        let _guard = SQLS_CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let first =
            std::env::temp_dir().join(format!("sqeel-sqls-config-{}-0.yml", std::process::id()));
        std::fs::write(&first, "planted").unwrap();
        let path = write_sqls_config("mysql://u:p@host/db", None).unwrap();
        assert_ne!(path, first, "must not reuse the pre-planted name");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("driver: mysql"));
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hover_text_scalar_string_extracted() {
        let contents = HoverContents::Scalar(MarkedString::String("hello".into()));
        assert_eq!(
            super::hover_text_from_contents(&contents),
            Some("hello".into())
        );
    }

    #[test]
    fn hover_text_scalar_language_string_extracted() {
        let contents = HoverContents::Scalar(MarkedString::LanguageString(LanguageString {
            language: "sql".into(),
            value: "SELECT 1".into(),
        }));
        assert_eq!(
            super::hover_text_from_contents(&contents),
            Some("SELECT 1".into())
        );
    }

    #[test]
    fn hover_text_array_joins_with_newlines() {
        let contents = HoverContents::Array(vec![
            MarkedString::String("line1".into()),
            MarkedString::String("line2".into()),
        ]);
        assert_eq!(
            super::hover_text_from_contents(&contents),
            Some("line1\nline2".into())
        );
    }

    #[test]
    fn hover_text_markup_extracted() {
        let contents = HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: "## schema.table".into(),
        });
        assert_eq!(
            super::hover_text_from_contents(&contents),
            Some("## schema.table".into())
        );
    }

    #[test]
    fn hover_text_empty_returns_none() {
        let contents = HoverContents::Scalar(MarkedString::String("   ".into()));
        assert_eq!(super::hover_text_from_contents(&contents), None);
    }

    fn make_sig(
        label: &str,
        params: Vec<ParameterLabel>,
        active_sig: Option<u32>,
        active_param: Option<u32>,
    ) -> SignatureHelp {
        SignatureHelp {
            signatures: vec![SignatureInformation {
                label: label.to_string(),
                documentation: None,
                parameters: Some(
                    params
                        .into_iter()
                        .map(|l| ParameterInformation {
                            label: l,
                            documentation: None,
                        })
                        .collect(),
                ),
                active_parameter: None,
            }],
            active_signature: active_sig,
            active_parameter: active_param,
        }
    }

    #[test]
    fn sig_help_label_extracted() {
        let sig = make_sig(
            "date_trunc(field text, source timestamp)",
            vec![],
            None,
            None,
        );
        assert_eq!(
            super::signature_help_text(&sig),
            Some("date_trunc(field text, source timestamp)".into())
        );
    }

    #[test]
    fn sig_help_active_param_simple_wrapped() {
        let sig = make_sig(
            "date_trunc(field text, source timestamp)",
            vec![
                ParameterLabel::Simple("field text".into()),
                ParameterLabel::Simple("source timestamp".into()),
            ],
            None,
            Some(0),
        );
        assert_eq!(
            super::signature_help_text(&sig),
            Some("date_trunc([field text], source timestamp)".into())
        );
    }

    #[test]
    fn sig_help_active_param_second_simple() {
        let sig = make_sig(
            "date_trunc(field text, source timestamp)",
            vec![
                ParameterLabel::Simple("field text".into()),
                ParameterLabel::Simple("source timestamp".into()),
            ],
            None,
            Some(1),
        );
        assert_eq!(
            super::signature_help_text(&sig),
            Some("date_trunc(field text, [source timestamp])".into())
        );
    }

    #[test]
    fn sig_help_active_param_offsets() {
        let label = "fn(a int, b text)";
        // "a int" is at bytes 3..8, "b text" at bytes 10..16
        let sig = make_sig(
            label,
            vec![
                ParameterLabel::LabelOffsets([3, 8]),
                ParameterLabel::LabelOffsets([10, 16]),
            ],
            None,
            Some(1),
        );
        assert_eq!(
            super::signature_help_text(&sig),
            Some("fn(a int, [b text])".into())
        );
    }

    #[test]
    fn sig_help_offsets_utf16_multibyte_label() {
        // LSP offsets are UTF-16 code units: α is one unit but two bytes,
        // so the raw offsets are not UTF-8 byte boundaries — the old code
        // panicked slicing label[4..8] (byte 4 is inside α).
        let label = "fn(α int, b text)";
        let sig = make_sig(
            label,
            vec![
                ParameterLabel::LabelOffsets([4, 8]),   // " int"
                ParameterLabel::LabelOffsets([10, 16]), // "b text"
            ],
            None,
            Some(0),
        );
        assert_eq!(
            super::signature_help_text(&sig),
            Some("fn(α[ int], b text)".into())
        );
    }

    #[test]
    fn sig_help_offsets_astral_char() {
        // An astral char (😀) is two UTF-16 units but four bytes.
        let label = "x😀 int";
        let sig = make_sig(
            label,
            vec![ParameterLabel::LabelOffsets([4, 7])], // "int"
            None,
            Some(0),
        );
        assert_eq!(super::signature_help_text(&sig), Some("x😀 [int]".into()));
    }

    #[test]
    fn utf16_to_byte_offset_lands_on_boundaries() {
        let f = super::utf16_to_byte_offset;
        // ASCII: UTF-16 offset == byte offset.
        assert_eq!(f("abc", 0), 0);
        assert_eq!(f("abc", 3), 3);
        // BMP multi-byte (α = 1 unit, 2 bytes).
        assert_eq!(f("aαb", 1), 1);
        assert_eq!(f("aαb", 2), 3);
        // Astral (😀 = 2 units, 4 bytes).
        assert_eq!(f("a😀b", 1), 1);
        assert_eq!(f("a😀b", 3), 5);
        // Past the end clamps to the string length.
        assert_eq!(f("aαb", 99), 4);
        assert_eq!(f("", 0), 0);
    }

    #[test]
    fn sig_help_empty_signatures_returns_none() {
        let sig = SignatureHelp {
            signatures: vec![],
            active_signature: None,
            active_parameter: None,
        };
        assert_eq!(super::signature_help_text(&sig), None);
    }

    #[test]
    fn sig_help_empty_label_returns_none() {
        let sig = SignatureHelp {
            signatures: vec![SignatureInformation {
                label: "   ".to_string(),
                documentation: None,
                parameters: None,
                active_parameter: None,
            }],
            active_signature: None,
            active_parameter: None,
        };
        assert_eq!(super::signature_help_text(&sig), None);
    }
}
