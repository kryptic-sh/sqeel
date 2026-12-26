mod keyring_store;

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use sqeel_core::{
    AppState,
    config::{
        KEYRING_WAITING,
        load_connection_files,
        load_connections_for,
        load_main_config,
        load_session_data,
        save_session,
        set_keyring_wait_hook,
    },
    db::{
        ConnectErrorKind,
        DbConnection,
    },
    ddl::parse_ddl,
    persistence::{
        load_result_for,
        sanitize_conn_slug,
    },
    schema::SchemaNode,
    state::cell_display,
    state::{
        ConnectTarget,
        Dial,
        QueryRequest,
        ResultsPane,
        ResultsTab,
        SchemaLoadRequest,
        mask_connection_name,
        mask_db_url_password,
        saved_for,
    },
};

/// Map C0/C1 control characters and DEL to printable glyphs so a DB cell
/// containing a raw terminal escape sequence (e.g. an OSC 52 clipboard
/// write, title spoofing) can never inject into the headless terminal.
/// Same mapping the TUI's renderer applies (hjkl-buffer-tui
/// `sanitize_control`): C0 → Control Pictures (U+2400..=U+241F), DEL →
/// U+2421, C1 → U+FFFD; tab is kept. Applied to table and CSV cell
/// output (JSON escapes control chars natively).
fn sanitize_cell(s: &str) -> String {
    s.chars()
        .map(|ch| match ch {
            '\t' => ch,
            '\0'..='\u{1f}' => char::from_u32(0x2400 + ch as u32).unwrap_or('\u{fffd}'),
            '\u{7f}' => '\u{2421}',
            '\u{80}'..='\u{9f}' => '\u{fffd}',
            _ => ch,
        })
        .collect()
}

const SAMPLE_QUERY: &str = "-- TODO: backfill display_name for legacy users
-- NOTE: emails are validated at the app layer, not here
-- INFO
-- WARN: schema may change before v1
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    email TEXT NOT NULL,        -- FIXME
    display_name TEXT NOT NULL  -- FIX truncation on long names
);

/* TODO: seed more users for fuzz testing.
   This block spans multiple lines on purpose. */
INSERT INTO users (email, display_name) VALUES ('alice@example.com', 'Alice');
INSERT INTO users (email, display_name) VALUES ('bob@example.com', 'Bob');

-- WARN: results pane is read-only
-- continuation inherits the WARN tint above
-- another continuation

-- XTODO: word-boundary check — must NOT highlight
SELECT * FROM users;
";

/// Repoint sqeel's config + data dirs at a fresh tempdir, then seed
/// a `sample` SQLite connection + a sample `.sql` buffer so the
/// user lands in a working state without touching their real
/// `~/.config/sqeel` or `~/.local/share/sqeel`.
///
/// Returns the sandbox root so `main()` can prompt for cleanup on
/// exit. The tempdir uses [`tempfile::Builder::keep`] so the dir
/// survives the process unless the user opts in to deletion.
fn bootstrap_sandbox(empty: bool) -> anyhow::Result<PathBuf> {
    let tmp = tempfile::Builder::new()
        .prefix("sqeel-sandbox-")
        .tempdir()?;
    let root: PathBuf = tmp.keep();
    let config = root.join("config");
    let data = root.join("data");
    let queries = data.join("queries");
    std::fs::create_dir_all(config.join("conns"))?;
    std::fs::create_dir_all(&queries)?;
    std::fs::create_dir_all(data.join("results"))?;

    if !empty {
        // Seed a sample SQLite connection pointing at a fresh DB file.
        let db_path = data.join("sample.db");
        let conn_toml = format!(
            "name = \"sample\"\nurl = \"sqlite://{}\"\n",
            db_path.display()
        );
        std::fs::write(config.join("conns").join("sample.toml"), conn_toml)?;

        // Seed a sample SQL buffer with a CREATE TABLE for users.
        std::fs::write(queries.join("sample_users.sql"), SAMPLE_QUERY)?;

        // Seed a session pointing at the sample connection so the TUI
        // opens it on launch instead of dropping the user into "no
        // connections selected".
        std::fs::write(
            config.join("session.toml"),
            "connection = \"sample\"\n\
             schema_cursor = 0\n\
             schema_expanded_paths = []\n\
             focus = \"Editor\"\n\
             tab_cursors = []\n\
             active_tab = 0\n\
             result_tabs = []\n\
             active_result_tab = 0\n",
        )?;
    }

    sqeel_core::config::set_config_dir_override(config);
    sqeel_core::persistence::set_data_dir_override(data);
    let label = if empty { "sandbox (empty)" } else { "sandbox" };
    eprintln!("sqeel {label}: {}", root.display());
    Ok(root)
}

/// Print a stderr y/N prompt and read a single line of stdin.
/// Returns true iff the user typed `y` or `Y` (with optional
/// whitespace). Default is "no" — Enter or any other key keeps
/// the dir intact so a misclick can't nuke the user's work.
fn prompt_yes_no(question: &str) -> bool {
    use std::io::{
        BufRead,
        Write,
    };
    eprint!("{question} [y/N]: ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim(), "y" | "Y")
}

/// Best-effort cleanup of the sandbox dir. Logged failures don't
/// surface as a process error — the user's work in the parent shell
/// shouldn't die because `/tmp` is wedged.
fn cleanup_sandbox(root: &std::path::Path) {
    if let Err(e) = std::fs::remove_dir_all(root) {
        eprintln!("sqeel sandbox: cleanup failed for {}: {e}", root.display());
    } else {
        eprintln!("sqeel sandbox: removed {}", root.display());
    }
}

/// ASCII-art banner. Regenerate with:
///
/// ```sh
/// figlet -f "ANSI Regular" sqeel > apps/sqeel/src/bin/art.txt
/// ```
const LONG_ABOUT: &str = concat!(
    "\n",
    include_str!("art.txt"),
    "\n",
    env!("CARGO_PKG_DESCRIPTION"),
    " · v",
    env!("CARGO_PKG_VERSION"),
);

#[derive(Parser)]
#[command(
    name = "sqeel",
    version,
    about,
    long_about = LONG_ABOUT,
)]
struct Args {
    /// Connection URL (e.g. mysql://user:pass@host/db).
    /// Prefer `$DATABASE_URL` or a saved connection: a password on the
    /// command line is visible in the process list for the app's lifetime.
    #[arg(short = 'u', long)]
    url: Option<String>,

    /// Named connection from config (e.g. local)
    #[arg(short = 'c', long)]
    connection: Option<String>,

    /// Show debug panel at the bottom
    #[arg(long)]
    debug: bool,

    /// Start in a fresh sandbox: a temp dir replaces `~/.config/sqeel`
    /// and `~/.local/share/sqeel`, pre-seeded with a `sample` SQLite
    /// connection backed by a temp DB and a sample SQL buffer that
    /// creates a `users` table. Useful for trying sqeel without
    /// touching your real config or for end-to-end tests. Passwords
    /// saved in a sandbox stay in its files, not in the OS keyring.
    #[arg(long)]
    sandbox: bool,

    /// Combine with `--sandbox` to skip the seeded sample connection
    /// and SQL buffer. The sandbox dirs exist but are empty, so the
    /// launch matches a fresh install — connection picker is empty
    /// and the add-connection form opens automatically.
    #[arg(long, requires = "sandbox")]
    empty: bool,

    /// Skip the splash screen on startup.
    #[arg(long)]
    no_splash: bool,

    /// Headless mode: execute the given SQL and print results to stdout
    /// (no TUI). Repeatable; each occurrence may hold multiple
    /// `;`-separated statements, run in order. Errors go to stderr and
    /// exit non-zero. Connection comes from --url / --connection /
    /// $DATABASE_URL (used without prompting in this mode).
    #[arg(short = 'e', long = "execute")]
    execute: Vec<String>,

    /// Output format for headless `-e` results.
    #[arg(long, value_enum, default_value_t = OutputFormat::Table, requires = "execute")]
    format: OutputFormat,

    /// Print shell completions to stdout and exit.
    #[arg(long, value_enum, value_name = "SHELL", exclusive = true)]
    completions: Option<CompletionShell>,

    /// Print the man page (troff) to stdout and exit.
    #[arg(long, exclusive = true)]
    man: bool,
}

/// Shells `--completions` can generate for: clap_complete's five core
/// shells plus nushell (separate generator crate).
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
    Nushell,
}

impl CompletionShell {
    fn generate(self, cmd: &mut clap::Command) {
        use clap_complete::Shell;
        let out = &mut std::io::stdout();
        match self {
            CompletionShell::Bash => clap_complete::generate(Shell::Bash, cmd, "sqeel", out),
            CompletionShell::Zsh => clap_complete::generate(Shell::Zsh, cmd, "sqeel", out),
            CompletionShell::Fish => clap_complete::generate(Shell::Fish, cmd, "sqeel", out),
            CompletionShell::Powershell => {
                clap_complete::generate(Shell::PowerShell, cmd, "sqeel", out)
            }
            CompletionShell::Elvish => clap_complete::generate(Shell::Elvish, cmd, "sqeel", out),
            CompletionShell::Nushell => {
                clap_complete::generate(clap_complete_nushell::Nushell, cmd, "sqeel", out)
            }
        }
    }
}

/// Headless `-e` output formats.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum OutputFormat {
    /// Space-aligned columns with a header row (human-friendly).
    Table,
    /// RFC 4180 CSV with a header row (pipe-friendly).
    Csv,
    /// JSON array of row objects keyed by column name.
    Json,
}

fn main() -> anyhow::Result<()> {
    let mut args = Args::parse();
    // A URL passed as a name would reach the screen and the session file.
    args.connection = args.connection.map(|name| mask_connection_name(&name));
    // Packaging helpers: emit completions / man page and exit before any
    // config, sandbox, or connection work happens.
    if let Some(shell) = args.completions {
        use clap::CommandFactory;
        shell.generate(&mut Args::command());
        return Ok(());
    }
    if args.man {
        use clap::CommandFactory;
        // Without `long_about`: roff fills the lines of its banner into one
        // another, so the page takes the one-line description instead.
        clap_mangen::Man::new(Args::command().long_about(None)).render(&mut std::io::stdout())?;
        return Ok(());
    }
    let sandbox_root: Option<PathBuf> = if args.sandbox {
        let root = bootstrap_sandbox(args.empty)?;
        // Auto-select the seeded connection so first launch lands on
        // a working pane instead of the empty connection picker.
        // `--empty` skips the seed, so leave `connection` unset and
        // let the first-run UX (open add-connection form) kick in.
        if !args.empty && args.connection.is_none() && args.url.is_none() {
            args.connection = Some("sample".into());
        }
        Some(root)
    } else {
        None
    };
    // `-e` with a URL from elsewhere than a saved connection needs no saved
    // password, and must not wait on a keyring prompt.
    let skip_keyring =
        !args.execute.is_empty() && (args.url.is_some() || args.connection.is_none());
    // A sandbox must not reach the real keyring: its entries are keyed by
    // connection name, so it would overwrite and delete real passwords.
    if !args.sandbox && !skip_keyring {
        set_keyring_wait_hook(Some(|| eprintln!("sqeel: {KEYRING_WAITING}")));
        keyring_store::register();
    }
    let state = AppState::new();
    state.lock().unwrap().debug_mode = args.debug;

    // Surface config errors instead of silently falling back to defaults —
    // a malformed user `config.toml`, an invalid validation bound (e.g.
    // `mouse_scroll_lines = 0`), or a non-single-char `leader_key` should
    // exit with the field-named diagnostic from `hjkl-config`.
    let main_config = load_main_config()?;
    let loaded = if skip_keyring {
        load_connection_files()
    } else {
        // `-e` uses only the connection it names.
        let only = (!args.execute.is_empty())
            .then_some(args.connection.as_deref())
            .flatten();
        load_connections_for(only)
    };
    let (conns, load_warnings) = loaded.unwrap_or_else(|e| {
        (
            Vec::new(),
            vec![format!("Saved connections were not loaded: {e}")],
        )
    });

    // ── Headless mode ────────────────────────────────────────────────────
    // `-e` runs the given SQL and exits without ever starting the TUI.
    // $DATABASE_URL is used without prompting here — headless runs are
    // scripts/pipes, not interactive sessions.
    if !args.execute.is_empty() {
        for warning in &load_warnings {
            eprintln!("sqeel: {warning}");
        }
        let url = args
            .url
            .clone()
            .or_else(|| {
                args.connection
                    .as_ref()
                    .and_then(|n| conns.iter().find(|c| c.name == *n).map(|c| c.url.clone()))
            })
            .or_else(|| std::env::var("DATABASE_URL").ok().filter(|v| !v.is_empty()));
        let Some(url) = url else {
            eprintln!("sqeel -e: no connection — pass --url, --connection, or set $DATABASE_URL");
            if let Some(root) = &sandbox_root {
                cleanup_sandbox(root);
            }
            std::process::exit(2);
        };
        let tls = saved_for(&conns, args.connection.as_deref(), &url).and_then(|c| c.tls.as_ref());
        let rt = tokio::runtime::Runtime::new()?;
        let code = rt.block_on(run_headless(
            &url,
            tls,
            &args.execute,
            args.format,
            main_config.editor.default_row_limit,
        ));
        // Headless sandbox runs (used by the integration tests) always
        // clean up — there's no terminal to prompt on.
        if let Some(root) = &sandbox_root {
            cleanup_sandbox(root);
        }
        std::process::exit(code);
    }

    // DATABASE_URL auto-pickup: prompt before the TUI enters its main loop so
    // the user is back at a normal terminal cursor (not inside alternate screen).
    if args.url.is_none()
        && args.connection.is_none()
        && !args.sandbox
        && matches!(std::env::var("DATABASE_URL"), Ok(ref v) if !v.is_empty())
    {
        let env_url = std::env::var("DATABASE_URL").unwrap();
        let masked = mask_db_url_password(&env_url);
        eprintln!("Use $DATABASE_URL? (y/N)");
        eprintln!("  {masked}");
        if prompt_yes_no("Connect") {
            args.url = Some(env_url);
        }
    }

    {
        let mut s = state.lock().unwrap();
        s.apply_editor_config(&main_config.editor);
        s.set_available_connections(conns.clone());
        if !load_warnings.is_empty() {
            s.notice = Some(load_warnings.join(". "));
        }
        // First-run UX: with no connections on disk and none passed
        // on the CLI, drop the user straight into the add-connection
        // form so the launch isn't a blank TUI. When ~/.pgpass entries
        // exist offer the picker first so credentials auto-populate.
        if conns.is_empty() && args.url.is_none() && args.connection.is_none() {
            let pgpass = sqeel_core::config::load_pgpass();
            if pgpass.is_empty() {
                s.open_add_connection();
            } else {
                s.pgpass_entries = pgpass;
                s.open_pgpass_picker();
            }
        }
    }

    let session = load_session_data();
    {
        let mut s = state.lock().unwrap();
        s.focus = session.focus;
        s.schema_search_query = session.schema_search.clone();
        let conn_for_results = args
            .connection
            .clone()
            .or_else(|| session.connection.clone());
        if let Some(name) = conn_for_results {
            let slug = sanitize_conn_slug(&name);
            s.result_tabs = session
                .result_tabs
                .iter()
                .filter_map(|r| {
                    let kind = if r.cancelled {
                        ResultsPane::Cancelled
                    } else if let Some(ref err) = r.error {
                        ResultsPane::Error(err.clone())
                    } else {
                        let filename = r.filename.as_ref()?;
                        ResultsPane::Results(load_result_for(&slug, filename).ok()?)
                    };
                    Some(ResultsTab {
                        query: r.query.clone(),
                        kind,
                        scroll: r.scroll,
                        col_scroll: r.col_scroll,
                        saved_filename: r.filename.clone(),
                        cursor: sqeel_core::state::ResultsCursor::default(),
                        selection: None,
                    })
                })
                .collect();
        }
        s.active_result_tab = session
            .active_result_tab
            .min(s.result_tabs.len().saturating_sub(1));
        if !s.result_tabs.is_empty() {
            s.editor_ratio = 0.5;
        }
    }
    let (url, conn_name) = if let Some(url) = args.url.clone() {
        let url_ref = url.clone();
        let name = args.connection.clone().or_else(|| {
            conns
                .iter()
                .find(|c| c.url == url_ref)
                .map(|c| c.name.clone())
        });
        (Some(url), name)
    } else {
        let name = args.connection.clone().or(session.connection.clone());
        let url = name
            .as_ref()
            .and_then(|n| conns.iter().find(|c| c.name == *n).map(|c| c.url.clone()));
        (url, name)
    };
    let session_schema_cursor = session.schema_cursor;
    let session_schema_cursor_path = session.schema_cursor_path;
    let session_schema_expanded_paths = session.schema_expanded_paths;
    let session_active_tab = session.active_tab;

    // Load scratch tabs from disk immediately — doesn't need the DB
    // handshake, so the user sees their last query as soon as the TUI
    // comes up even if the connection is slow or fails entirely.
    // Scratches are connection-agnostic so they load regardless of
    // whether a connection name was resolved.
    {
        let mut s = state.lock().unwrap();
        if let Some(name) = &conn_name {
            s.active_connection = Some(name.clone());
        }
        s.load_tabs();
        // Restore per-tab cursor positions + connection bindings from the
        // session file (bindings drive per-tab connections; the cursor
        // seed also fixes the previously write-only tab_cursors field).
        let saved: Vec<(String, usize, usize, Option<String>)> = session
            .tab_cursors
            .iter()
            .map(|t| (t.name.clone(), t.row, t.col, t.connection.clone()))
            .collect();
        s.apply_tab_cursors(&saved);
        if session_active_tab < s.tabs.len() {
            s.switch_to_tab(session_active_tab);
        }
    }

    // Runtime for async setup (initial connect + reconnection watcher).
    // TuiProvider::run creates its own runtime; must not be called from inside one.
    let rt = tokio::runtime::Runtime::new()?;

    if let Some(url) = url {
        // Spawn — don't block. Slow DB handshakes must not freeze the TUI.
        {
            let mut s = state.lock().unwrap();
            s.schema_connecting = true;
            s.set_status(format!("Connecting to {}…", mask_db_url_password(&url)));
        }
        let connect_state = state.clone();
        // Without a `--url`, the URL was read from the connection of this name.
        let target = match &conn_name {
            Some(name) if args.url.is_none() => ConnectTarget::Saved(name.clone()),
            _ => ConnectTarget::for_url(&conns, args.connection.as_deref(), &url),
        };
        rt.spawn(async move {
            connect_and_spawn(
                &connect_state,
                target,
                session_schema_cursor,
                session_schema_cursor_path,
                session_schema_expanded_paths,
                session_active_tab,
            )
            .await;
        });
    }

    let watcher_state = state.clone();
    rt.spawn(async move {
        let mut last_written_conn: Option<String> = None;
        let mut last_written_cursor: usize = 0;
        let mut last_written_cursor_path: Option<String> = None;
        let mut last_written_expanded_paths: Vec<String> = Vec::new();
        let mut last_written_focus = sqeel_core::state::Focus::default();
        let mut last_written_search: Option<String> = None;
        let mut last_written_tab_cursors: Vec<sqeel_core::config::TabCursor> = Vec::new();
        let mut last_written_active_tab: usize = 0;
        let mut last_written_result_tabs: Vec<sqeel_core::config::SavedResultRef> = Vec::new();
        let mut last_written_active_result_tab: usize = 0;
        let mut dirty = false;
        let mut pending_conn: Option<String> = None;
        let mut pending_cursor: usize = 0;
        let mut pending_cursor_path: Option<String> = None;
        let mut pending_expanded_paths: Vec<String> = Vec::new();
        let mut pending_focus = sqeel_core::state::Focus::default();
        let mut pending_search: Option<String> = None;
        let mut pending_tab_cursors: Vec<sqeel_core::config::TabCursor> = Vec::new();
        let mut pending_active_tab: usize = 0;
        let mut pending_result_tabs: Vec<sqeel_core::config::SavedResultRef> = Vec::new();
        let mut pending_active_result_tab: usize = 0;
        let mut last_write = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(2))
            .unwrap_or_else(std::time::Instant::now);

        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let reconnect = watcher_state.lock().unwrap().pending_reconnect.take();
            if let Some(target) = reconnect {
                connect_and_spawn(&watcher_state, target, 0, None, Vec::new(), 0).await;
            }

            let s = watcher_state.lock().unwrap();
            let conn = s.active_connection.clone();
            let cursor = s.schema_cursor;
            let cursor_path = s.schema_cursor_path_string();
            let expanded_paths = s.schema_expanded_paths();
            let focus = s.focus;
            let search = s.schema_search_query.clone();
            let loading = s.schema_loading;
            let tab_cursors: Vec<sqeel_core::config::TabCursor> = s
                .tab_cursor_snapshot()
                .into_iter()
                .map(
                    |(name, row, col, connection)| sqeel_core::config::TabCursor {
                        name,
                        row,
                        col,
                        connection,
                    },
                )
                .collect();
            let active_tab = s.active_tab;
            let result_tabs: Vec<sqeel_core::config::SavedResultRef> = s
                .result_tabs
                .iter()
                .filter_map(saved_ref_from_tab)
                .collect();
            let active_result_tab = s.active_result_tab;
            drop(s);

            // Skip while the schema is still loading: schema_nodes is partial,
            // so schema_expanded_paths() would write a truncated set and clobber
            // the user's saved expansion.
            if loading {
                continue;
            }

            if conn.is_some()
                && (conn != last_written_conn
                    || cursor != last_written_cursor
                    || cursor_path != last_written_cursor_path
                    || expanded_paths != last_written_expanded_paths
                    || focus != last_written_focus
                    || search != last_written_search
                    || tab_cursors != last_written_tab_cursors
                    || active_tab != last_written_active_tab
                    || result_tabs != last_written_result_tabs
                    || active_result_tab != last_written_active_result_tab)
            {
                pending_conn = conn;
                pending_cursor = cursor;
                pending_cursor_path = cursor_path;
                pending_expanded_paths = expanded_paths;
                pending_focus = focus;
                pending_search = search;
                pending_tab_cursors = tab_cursors;
                pending_active_tab = active_tab;
                pending_result_tabs = result_tabs;
                pending_active_result_tab = active_result_tab;
                dirty = true;
            }

            if dirty && last_write.elapsed() >= std::time::Duration::from_millis(1000) {
                if let Some(ref name) = pending_conn
                    && let Err(e) = save_session(
                        name,
                        pending_cursor,
                        pending_cursor_path.clone(),
                        pending_expanded_paths.clone(),
                        pending_focus,
                        pending_search.clone(),
                        pending_tab_cursors.clone(),
                        pending_active_tab,
                        pending_result_tabs.clone(),
                        pending_active_result_tab,
                    )
                {
                    tracing::warn!(error = %e, "session save failed");
                }
                last_written_conn = pending_conn.clone();
                last_written_cursor = pending_cursor;
                last_written_cursor_path = pending_cursor_path.clone();
                last_written_expanded_paths = pending_expanded_paths.clone();
                last_written_focus = pending_focus;
                last_written_search = pending_search.clone();
                last_written_tab_cursors = pending_tab_cursors.clone();
                last_written_active_tab = pending_active_tab;
                last_written_result_tabs = pending_result_tabs.clone();
                last_written_active_result_tab = pending_active_result_tab;
                dirty = false;
                last_write = std::time::Instant::now();
            }
        }
    });

    // The TUI draws its own message: a line on stderr would land on its screen.
    set_keyring_wait_hook(None);
    // Applied after the cleanup, which a TUI error must not skip.
    let ran = sqeel_tui::run(state.clone(), !args.no_splash);

    // Stop the handshakes, then delete an `sqls` config the TUI never took: it
    // can hold a password.
    drop(rt);
    let untaken = state.lock().unwrap().pending_sqls_config.take();
    if let Some(config) = untaken {
        // A file left behind cannot be acted on.
        let _ = std::fs::remove_file(config);
    }
    ran?;

    // Sandbox-cleanup prompt. The TUI has surrendered the terminal,
    // so a plain stderr prompt + stdin read is fine — the user is
    // back at their shell-style cursor.
    //
    // SQEEL_SANDBOX_AUTOCLEAN=1 skips the prompt and always deletes —
    // for the pty e2e harness, where the TUI's async stdin reader races
    // the prompt for any scripted answer bytes (kill-on-drop would leak
    // a temp dir per test otherwise).
    if let Some(root) = sandbox_root {
        eprintln!("\nsqeel sandbox: {}", root.display());
        let autoclean = matches!(
            std::env::var("SQEEL_SANDBOX_AUTOCLEAN"),
            Ok(ref v) if v == "1"
        );
        if autoclean || prompt_yes_no("Delete sandbox dir?") {
            cleanup_sandbox(&root);
        } else {
            eprintln!(
                "sqeel sandbox: kept at {} — `rm -rf` it when done.",
                root.display()
            );
        }
    }
    Ok(())
}

// ── Headless execution ───────────────────────────────────────────────────

/// Connect, run every statement in `chunks` (each chunk may hold several
/// `;`-separated statements), print results to stdout in `format`, and
/// return the process exit code: 0 on success, 1 on the first SQL /
/// connection error (remaining statements are skipped).
async fn run_headless(
    url: &str,
    tls: Option<&sqeel_core::config::TlsConfig>,
    chunks: &[String],
    format: OutputFormat,
    row_limit: usize,
) -> i32 {
    let conn = match DbConnection::connect(url, tls).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("sqeel -e: connection failed: {e}");
            return 1;
        }
    };
    for chunk in chunks {
        let stmts: Vec<String> = sqeel_core::highlight::split_statements(chunk);
        for stmt in stmts {
            match conn.execute_with_limit(&stmt, row_limit).await {
                Ok(sqeel_core::db::ExecOutcome::Rows(r)) => {
                    if r.limited {
                        // stderr, like the non-query summaries — stdout
                        // stays pure data.
                        eprintln!(
                            "note: auto-applied LIMIT {row_limit}; add an explicit LIMIT or raise editor.default_row_limit"
                        );
                    }
                    print_result(&r, format)
                }
                Ok(sqeel_core::db::ExecOutcome::NonQuery {
                    verb,
                    rows_affected,
                }) => {
                    // Summaries go to stderr so stdout stays pure data
                    // for pipes.
                    eprintln!("{verb}: {rows_affected} rows affected");
                }
                // Future ExecOutcome variants — nothing to print.
                Ok(_) => {}
                Err(e) => {
                    eprintln!("sqeel -e: {e}");
                    return 1;
                }
            }
        }
    }
    0
}

/// Print one result set to stdout in the requested format.
fn print_result(r: &sqeel_core::state::QueryResult, format: OutputFormat) {
    match format {
        OutputFormat::Table => {
            let widths: Vec<usize> = r
                .columns
                .iter()
                .enumerate()
                .map(|(i, col)| {
                    r.rows
                        .iter()
                        .map(|row| {
                            row.get(i)
                                .map(|s| cell_display(s).chars().count())
                                .unwrap_or(0)
                        })
                        .max()
                        .unwrap_or(0)
                        .max(col.chars().count())
                })
                .collect();
            let fmt_row = |cells: &[String]| -> String {
                cells
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{:<w$}", c, w = widths.get(i).copied().unwrap_or(0)))
                    .collect::<Vec<_>>()
                    .join("  ")
                    .trim_end()
                    .to_string()
            };
            println!(
                "{}",
                fmt_row(
                    &r.columns
                        .iter()
                        .map(|c| sanitize_cell(c))
                        .collect::<Vec<_>>()
                )
            );
            println!(
                "{}",
                widths
                    .iter()
                    .map(|w| "-".repeat(*w))
                    .collect::<Vec<_>>()
                    .join("  ")
            );
            for row in &r.rows {
                let display: Vec<String> =
                    row.iter().map(|c| sanitize_cell(cell_display(c))).collect();
                println!("{}", fmt_row(&display));
            }
        }
        OutputFormat::Csv => {
            let esc = |s: &str| -> String {
                if s.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", s.replace('"', "\"\""))
                } else {
                    s.to_string()
                }
            };
            println!(
                "{}",
                r.columns
                    .iter()
                    .map(|c| esc(&sanitize_cell(c)))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            for row in &r.rows {
                println!(
                    "{}",
                    row.iter()
                        .map(|c| esc(&sanitize_cell(cell_display(c))))
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
        }
        OutputFormat::Json => {
            let objs: Vec<serde_json::Value> = r
                .rows
                .iter()
                .map(|row| {
                    let map: serde_json::Map<String, serde_json::Value> = r
                        .columns
                        .iter()
                        .zip(row.iter())
                        .map(|(c, v)| {
                            // SQL NULL → real JSON null (the whole point of
                            // typed cells for machine consumers).
                            let value = match v {
                                Some(text) => serde_json::Value::String(text.clone()),
                                None => serde_json::Value::Null,
                            };
                            (c.clone(), value)
                        })
                        .collect();
                    serde_json::Value::Object(map)
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::Value::Array(objs))
                    .unwrap_or_else(|_| "[]".to_string())
            );
        }
    }
}

fn saved_ref_from_tab(t: &ResultsTab) -> Option<sqeel_core::config::SavedResultRef> {
    use sqeel_core::config::SavedResultRef;
    use sqeel_core::state::ResultsPane as P;
    match &t.kind {
        P::Results(_) => {
            let filename = t.saved_filename.clone()?;
            Some(SavedResultRef {
                filename: Some(filename),
                query: t.query.clone(),
                scroll: t.scroll,
                col_scroll: t.col_scroll,
                error: None,
                cancelled: false,
            })
        }
        P::Error(msg) => Some(SavedResultRef {
            filename: None,
            query: t.query.clone(),
            scroll: t.scroll,
            col_scroll: t.col_scroll,
            error: Some(msg.clone()),
            cancelled: false,
        }),
        // Skipped persists as `cancelled` too — after a restart the
        // distinction (user Ctrl-C vs batch abort) no longer matters.
        P::Cancelled | P::Skipped => Some(SavedResultRef {
            filename: None,
            query: t.query.clone(),
            scroll: t.scroll,
            col_scroll: t.col_scroll,
            error: None,
            cancelled: true,
        }),
        // NonQuery results aren't worth restoring across launches —
        // they describe a one-shot statement (CREATE TABLE / INSERT /
        // …) whose summary loses meaning once the user reopens the
        // app and the rows_affected count no longer matches reality.
        P::Loading | P::Empty | P::NonQuery { .. } => None,
        _ => None,
    }
}

async fn connect_and_spawn(
    state: &Arc<std::sync::Mutex<AppState>>,
    target: ConnectTarget,
    session_schema_cursor: usize,
    session_schema_cursor_path: Option<String>,
    session_schema_expanded_paths: Vec<String>,
    session_active_tab: usize,
) {
    let dial = {
        let mut s = state.lock().unwrap();
        s.schema_connecting = true;
        target.dial(&s.available_connections)
    };
    let connected = match dial {
        Ok(dial) => {
            let conn = DbConnection::connect(&dial.url, dial.tls.as_ref()).await;
            conn.map(|conn| (conn, dial))
                .map_err(|e| (e.kind, e.to_string()))
        }
        Err(gone) => Err((ConnectErrorKind::Other, gone)),
    };
    match connected {
        Ok((conn, dial)) => {
            // Written before the state is locked, as it is file I/O.
            let sqls = sqeel_core::lsp::write_sqls_config(&dial.url, dial.tls.as_ref());
            // One lock from the check to the registration, so that no edit or
            // switch comes between them.
            let stale_sqls = {
                let mut s = state.lock().unwrap();
                if s.requeue_if_changed(&target, &dial) {
                    sqls.ok()
                } else {
                    // Wipe any previous failure now that we're back online.
                    s.schema_connecting = false;
                    s.schema_connect_error = None;
                    s.schema_connect_error_kind = None;
                    s.schema_connect_target = None;
                    s.show_connect_error_popup = false;
                    s.set_status(format!("Connected: {}", dial.name));
                    // Tabs are connection-agnostic now — main() already
                    // populated them on startup. Don't reload here; that
                    // would clobber any edits the user made while waiting
                    // for the handshake.
                    let already_loaded = !s.tabs.is_empty();
                    s.active_connection = Some(dial.name.clone());
                    s.active_dialect = sqeel_core::highlight::Dialect::from_url(&dial.url);
                    // Give `sqls` the connection, so that the LSP can resolve
                    // schema and emit useful diagnostics. Main loop picks up
                    // `pending_sqls_config` and restarts the LSP with
                    // `--config=<path>`.
                    let stale = s.queue_sqls(sqls);
                    if !already_loaded {
                        s.load_tabs();
                        if session_active_tab < s.tabs.len() {
                            s.switch_to_tab(session_active_tab);
                        }
                    }
                    // Mark loading so the session watcher won't persist the
                    // empty schema_expanded_paths before the loader has had a
                    // chance to restore them from the session file.
                    s.schema_loading = true;
                    spawn_executor(
                        state,
                        &mut s,
                        conn,
                        &dial,
                        session_schema_cursor,
                        session_schema_cursor_path,
                        session_schema_expanded_paths,
                    );
                    stale
                }
            };
            if let Some(config) = stale_sqls {
                // It can hold a password; a file left behind cannot be acted on.
                let _ = std::fs::remove_file(config);
            }
        }
        Err((kind, msg)) => {
            let mut s = state.lock().unwrap();
            // Cancel pending "connecting"/"loading" state and surface
            // the failure in the sidebar so the user isn't stuck
            // staring at a perpetual "Connecting…" placeholder. The
            // error stays in the sidebar — no result-tab push, since
            // the user expects the failure to live next to the thing
            // that failed (the schema explorer), not in the results
            // pane.
            s.schema_connecting = false;
            s.schema_loading = false;
            s.schema_connect_error = Some(msg);
            s.schema_connect_error_kind = Some(kind);
            s.schema_connect_target = Some(target);
        }
    }
}

/// Persist a result off the global state lock: snapshot the data, then
/// serialize + write + evict on the blocking pool so a big result set
/// never stalls the render loop's frame lock. Returns the saved filename
/// (or None on failure), matching `persist_result`'s contract.
async fn persist_result_off_lock(
    conn_slug: &str,
    query: &str,
    r: &sqeel_core::state::QueryResult,
) -> Option<String> {
    let slug = conn_slug.to_string();
    let q = query.to_string();
    let snapshot = r.clone();
    tokio::task::spawn_blocking(move || sqeel_core::persistence::save_result(&slug, &q, &snapshot))
        .await
        .ok()
        .and_then(|res| res.ok())
}

/// Register `conn` as the live connection `dial` names, under the lock `s`
/// that found it still wanted, and start its tasks.
fn spawn_executor(
    state: &Arc<std::sync::Mutex<AppState>>,
    s: &mut AppState,
    conn: DbConnection,
    dial: &Dial,
    session_schema_cursor: usize,
    session_schema_cursor_path: Option<String>,
    session_schema_expanded_paths: Vec<String>,
) {
    let state = state.clone();
    let conn = Arc::new(conn);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<QueryRequest>(8);
    s.query_tx = Some(tx.clone());

    let conn_name = dial.name.clone();
    let conn_slug = sanitize_conn_slug(&conn_name);
    let query_tx_for_registry = tx;

    // ── Lazy schema loader ───────────────────────────────────────────────────
    // Bounded-concurrency worker that handles one SchemaLoadRequest at a time:
    // Databases (initial) → Tables(db) when a db is expanded → Columns(db,table)
    // when a table is expanded. Nothing is fetched unless the user opens that
    // level of the sidebar.
    // Bounded to 64 to prevent OOM from burst schema expansions. The
    // in-flight dedup in `request_schema_load` prevents starvation.
    let (load_tx, load_rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
    // Weak, so that the loader ends, and lets the pool go, with the senders.
    let loader_tx = load_tx.downgrade();
    s.schema_load_tx = Some(load_tx.clone());
    // Register this connection's live handles so tab switches back to
    // it are a channel swap instead of a reconnect. Keyed by name; a
    // reconnect of the same name replaces the entry and the orphaned
    // executor/loader wind down when their senders drop.
    if !conn_name.is_empty() {
        s.connection_registry.insert(
            conn_name.clone(),
            sqeel_core::state::ConnHandles {
                query_tx: query_tx_for_registry,
                schema_load_tx: load_tx,
                conn: Some(conn.clone()),
                tls_of: dial.tls_of.clone(),
            },
        );
    }
    // Kick off the initial db list; toggles after that drive further loads.
    s.request_schema_load(SchemaLoadRequest::Databases);

    // If the session restored expanded db/table nodes from cache, fire
    // lazy loads for them so the user sees fresh data for whatever was
    // open last time. Collect first: `s` cannot be read while it sends.
    let pending: Vec<SchemaLoadRequest> = collect_expanded_load_requests(&s.schema_nodes);
    s.request_schema_loads(pending);

    let schema_conn = conn.clone();
    let schema_state = state.clone();
    tokio::spawn(schema_loader_task(
        schema_conn,
        schema_state,
        load_rx,
        loader_tx,
        session_schema_cursor,
        session_schema_cursor_path,
        session_schema_expanded_paths,
    ));

    tokio::spawn(async move {
        while let Some(req) = rx.recv().await {
            // Clear any stale cancel signal left over from a previous
            // request (e.g. user pressed Ctrl-C while idle) so the new
            // query doesn't abort before it starts.
            let cancel = state.lock().unwrap().cancel_control.clone();
            cancel.reset();
            match req {
                QueryRequest::Single(query, tab_idx) => {
                    let row_limit = state.lock().unwrap().default_row_limit;
                    let outcome = tokio::select! {
                        r = conn.execute_with_limit(&query, row_limit) => Some(r),
                        _ = cancel.cancelled() => None,
                    };
                    let filename = match &outcome {
                        Some(Ok(sqeel_core::db::ExecOutcome::Rows(r))) => {
                            persist_result_off_lock(&conn_slug, &query, r).await
                        }
                        _ => None,
                    };
                    let mut s = state.lock().unwrap();
                    s.batch_in_progress = false;
                    let _ = apply_exec_outcome(
                        &mut s, tab_idx, &query, &conn_slug, &conn_name, outcome, filename,
                    );
                }
                QueryRequest::Batch(queries, start_idx) => {
                    let (stop_on_error, batch_start, row_limit) = {
                        let mut s = state.lock().unwrap();
                        (s.stop_on_error, s.start_batch(), s.default_row_limit)
                    };
                    let query_count = queries.len();
                    for (i, query) in queries.into_iter().enumerate() {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let tab_idx = start_idx + i;
                        let outcome = tokio::select! {
                            r = conn.execute_with_limit(&query, row_limit) => Some(r),
                            _ = cancel.cancelled() => None,
                        };
                        let filename = match &outcome {
                            Some(Ok(sqeel_core::db::ExecOutcome::Rows(r))) => {
                                persist_result_off_lock(&conn_slug, &query, r).await
                            }
                            _ => None,
                        };
                        let stop = {
                            let mut s = state.lock().unwrap();
                            match apply_exec_outcome(
                                &mut s, tab_idx, &query, &conn_slug, &conn_name, outcome, filename,
                            ) {
                                ExecDisposition::Ok => false,
                                ExecDisposition::Err => stop_on_error,
                                ExecDisposition::Cancelled => true,
                            }
                        };
                        if stop {
                            // Mark remaining loading tabs as skipped so the
                            // UI stops showing them as pending. `Skipped`
                            // (not `Cancelled`): these never ran because an
                            // earlier statement failed or was cancelled.
                            let mut s = state.lock().unwrap();
                            for j in (i + 1)..query_count {
                                let remaining_idx = start_idx + j;
                                s.finish_result_tab(remaining_idx, ResultsPane::Skipped);
                            }
                            s.results_dirty = true;
                            break;
                        }
                    }
                    let mut s = state.lock().unwrap();
                    s.end_batch(batch_start);
                }
            }
            // Reset again so a cancel-late (fired between breakout and
            // here) doesn't leak into the next request.
            cancel.reset();
        }
    });
}

/// How a finished (or aborted) statement should steer the batch loop.
enum ExecDisposition {
    /// Applied normally — keep going.
    Ok,
    /// SQL error — stop the batch when `stop_on_error` is set.
    Err,
    /// User cancelled mid-flight — always stop the batch.
    Cancelled,
}

/// Apply one statement's execution outcome to the results tab at
/// `tab_idx`. Shared by the Single and Batch executor arms so the two
/// can't drift (history + widths + DDL invalidation + the Cancelled
/// marker all live here; the caller persists the result off-lock and
/// hands the saved filename in). `None` = the select! lost to the
/// cancel token.
fn apply_exec_outcome(
    s: &mut AppState,
    tab_idx: usize,
    query: &str,
    _conn_slug: &str,
    conn_name: &str,
    outcome: Option<anyhow::Result<sqeel_core::db::ExecOutcome>>,
    filename: Option<String>,
) -> ExecDisposition {
    let disposition = match outcome {
        Some(Ok(sqeel_core::db::ExecOutcome::Rows(mut r))) => {
            s.push_history(query, Some(conn_name.to_string()));
            r.compute_col_widths();
            s.finish_result_tab(tab_idx, ResultsPane::Results(r));
            if let Some(tab) = s.result_tabs.get_mut(tab_idx) {
                tab.saved_filename = filename;
            }
            if let Some(effect) = parse_ddl(query) {
                s.invalidate_for_ddl(&effect);
            }
            ExecDisposition::Ok
        }
        Some(Ok(sqeel_core::db::ExecOutcome::NonQuery {
            verb,
            rows_affected,
        })) => {
            s.push_history(query, Some(conn_name.to_string()));
            s.finish_result_tab(
                tab_idx,
                ResultsPane::NonQuery {
                    verb,
                    rows_affected,
                },
            );
            if let Some(effect) = parse_ddl(query) {
                s.invalidate_for_ddl(&effect);
            }
            ExecDisposition::Ok
        }
        Some(Err(e)) => {
            s.finish_result_tab(tab_idx, ResultsPane::Error(e.to_string()));
            ExecDisposition::Err
        }
        None => {
            // Cancelled before the query completed.
            s.finish_result_tab(tab_idx, ResultsPane::Cancelled);
            ExecDisposition::Cancelled
        }
        // Future ExecOutcome variants — treat as no-op for now.
        Some(Ok(_)) => ExecDisposition::Ok,
    };
    s.results_dirty = true;
    disposition
}

/// Retry an async DB call once after a short delay on failure. Covers transient
/// network blips and connection-pool flakes without masking real schema errors.
async fn retry_once<T, Fut, F>(mut f: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    match f().await {
        Ok(v) => Ok(v),
        Err(_) => {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            f().await
        }
    }
}

/// Walk the tree and emit a load request for every expanded node whose
/// children haven't been fetched this session. Called at startup so cached
/// nodes the user had open last time refresh automatically.
fn collect_expanded_load_requests(nodes: &[SchemaNode]) -> Vec<SchemaLoadRequest> {
    let mut out = Vec::new();
    for db in nodes {
        if let SchemaNode::Database {
            name: db_name,
            expanded: true,
            tables,
            tables_loaded_at: None,
            ..
        } = db
        {
            out.push(SchemaLoadRequest::Tables {
                db: db_name.clone(),
            });
            // Tables aren't loaded yet, so we can't queue Columns requests
            // here — they fire when set_db_tables completes and the user's
            // saved expansion is re-applied.
            let _ = tables;
            continue;
        }
        if let SchemaNode::Database {
            name: db_name,
            tables,
            ..
        } = db
        {
            for table in tables {
                if let SchemaNode::Table {
                    name: tname,
                    expanded: true,
                    columns_loaded_at: None,
                    ..
                } = table
                {
                    out.push(SchemaLoadRequest::Columns {
                        db: db_name.clone(),
                        table: tname.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Long-lived task that services lazy-load requests from the sidebar. Runs
/// each request inside a Semaphore-gated spawn so opening many nodes in a
/// row doesn't hammer the connection pool.
async fn schema_loader_task(
    conn: Arc<DbConnection>,
    state: Arc<std::sync::Mutex<AppState>>,
    mut rx: tokio::sync::mpsc::Receiver<SchemaLoadRequest>,
    tx: tokio::sync::mpsc::WeakSender<SchemaLoadRequest>,
    session_schema_cursor: usize,
    session_schema_cursor_path: Option<String>,
    session_schema_expanded_paths: Vec<String>,
) {
    // DuckDB exposes a single connection behind a Mutex; concurrent schema
    // loads would all contend on that lock, producing no real parallelism and
    // risking starvation. Cap to 1 for DuckDB; other engines can run up to 8
    // concurrent loads because they have proper connection pools.
    let load_concurrency: usize = if conn.is_duckdb() { 1 } else { 8 };
    let sem = Arc::new(tokio::sync::Semaphore::new(load_concurrency));
    // On the first Databases response we also re-apply the user's saved
    // expansion (if any) so lazy fetches fire for nodes they had open.
    let mut databases_loaded = false;

    while let Some(req) = rx.recv().await {
        let permit = sem.clone().acquire_owned().await.unwrap();
        let conn = conn.clone();
        let state = state.clone();
        let req_tx = tx.clone();
        let apply_saved_expansion =
            !databases_loaded && matches!(req, SchemaLoadRequest::Databases);
        if matches!(req, SchemaLoadRequest::Databases) {
            databases_loaded = true;
        }
        let session_expanded = session_schema_expanded_paths.clone();
        let session_cursor_path = session_schema_cursor_path.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let finish_req = req.clone();
            // Per-tab connections: this loader serves ONE connection. If
            // another became active (tab switch, edit, delete) the fetched
            // data must not be spliced into the sidebar — it describes a
            // different database. Its channel tells it apart, also from a
            // later connection of the same name. Bookkeeping still runs so
            // the spinner counters stay sane.
            let still_active = |s: &AppState| {
                req_tx.upgrade().is_some_and(|mine| {
                    s.schema_load_tx
                        .as_ref()
                        .is_some_and(|active| active.same_channel(&mine))
                })
            };
            let send = |req: SchemaLoadRequest| {
                if let Some(tx) = req_tx.upgrade()
                    && let Err(e) = tx.try_send(req)
                {
                    tracing::warn!("schema follow-up send failed: {e}");
                }
            };
            if !still_active(&state.lock().unwrap()) {
                state.lock().unwrap().finish_schema_load(&finish_req);
                return;
            }
            match req {
                SchemaLoadRequest::Databases => {
                    match retry_once(|| conn.load_schema_databases()).await {
                        Ok(db_shells) => {
                            let names: Vec<String> = db_shells
                                .iter()
                                .filter_map(|n| match n {
                                    SchemaNode::Database { name, .. } => Some(name.clone()),
                                    _ => None,
                                })
                                .collect();
                            let mut s = state.lock().unwrap();
                            if still_active(&s) {
                                s.merge_db_list(&names);
                                if apply_saved_expansion {
                                    s.restore_schema_expanded_paths(&session_expanded);
                                    let restored = session_cursor_path
                                        .as_deref()
                                        .map(|p| s.restore_schema_cursor_by_path(p))
                                        .unwrap_or(false);
                                    if !restored {
                                        s.rebuild_schema_cache_if_dirty();
                                        let max = s.visible_schema_items().len().saturating_sub(1);
                                        s.schema_cursor = session_schema_cursor.min(max);
                                    }
                                    // Queue follow-up Tables requests for any
                                    // db that's currently expanded.
                                    collect_expanded_load_requests(&s.schema_nodes)
                                        .into_iter()
                                        .for_each(send);
                                }
                            }
                        }
                        Err(e) => {
                            let mut s = state.lock().unwrap();
                            if still_active(&s) {
                                s.set_status(format!("Schema load failed: {e}"));
                            }
                        }
                    }
                }
                SchemaLoadRequest::Tables { db } => {
                    match retry_once(|| conn.list_tables(&db)).await {
                        Ok(table_names) => {
                            // set_db_tables may reuse existing Table nodes; we
                            // then need to queue Columns for any of those that
                            // the user already had expanded.
                            let mut s = state.lock().unwrap();
                            if still_active(&s) {
                                s.set_db_tables(&db, &table_names);
                                collect_expanded_load_requests(&s.schema_nodes)
                                    .into_iter()
                                    .filter(|r| match r {
                                        SchemaLoadRequest::Columns { db: rd, .. } => rd == &db,
                                        _ => false,
                                    })
                                    .for_each(send);
                            }
                        }
                        Err(e) => {
                            let mut s = state.lock().unwrap();
                            if still_active(&s) {
                                s.set_status(format!("Tables load failed ({db}): {e}"));
                            }
                        }
                    }
                }
                SchemaLoadRequest::Columns { db, table } => {
                    // Fetch columns, indexes, and FK constraints concurrently.
                    // tokio::join! is used inside list_table_relations so a failed
                    // index/FK query doesn't abort the column load.
                    let (raw_cols, raw_idxs, raw_fks) =
                        conn.list_table_relations(&db, &table).await;
                    let col_nodes: Vec<SchemaNode> = raw_cols
                        .into_iter()
                        .map(|c| SchemaNode::Column {
                            name: c.name,
                            type_name: c.type_name,
                            nullable: c.nullable,
                            is_pk: c.is_pk,
                        })
                        .collect();
                    let idx_nodes: Vec<SchemaNode> = raw_idxs
                        .into_iter()
                        .map(|i| SchemaNode::Index {
                            name: i.name,
                            cols: i.cols,
                            unique: i.unique,
                        })
                        .collect();
                    let fk_nodes: Vec<SchemaNode> = raw_fks
                        .into_iter()
                        .map(|f| SchemaNode::ForeignKey {
                            name: f.name,
                            cols: f.cols,
                            ref_table: f.ref_table,
                            ref_cols: f.ref_cols,
                        })
                        .collect();
                    let mut s = state.lock().unwrap();
                    if still_active(&s) {
                        s.set_table_relations(&db, &table, col_nodes, idx_nodes, fk_nodes);
                    }
                }
            }
            state.lock().unwrap().finish_schema_load(&finish_req);
        });
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use clap::CommandFactory;
    use sqeel_core::config::{
        ConnectionConfig,
        TlsConfig,
    };
    use sqeel_core::state::{
        SqlsStop,
        TabEntry,
    };

    /// Run one handshake of the TUI on `rt`.
    fn dial(
        rt: &tokio::runtime::Runtime,
        state: &Arc<std::sync::Mutex<AppState>>,
        target: ConnectTarget,
    ) {
        rt.block_on(connect_and_spawn(state, target, 0, None, Vec::new(), 0));
    }

    /// The refused connection is not dialled again once it is gone, and never
    /// without its table.
    #[test]
    fn the_tui_dials_a_connection_only_under_its_tls_table() {
        use std::io::{
            Read as _,
            Write as _,
        };
        use std::sync::atomic::{
            AtomicUsize,
            Ordering,
        };

        // A PostgreSQL server without TLS: it answers the TLS request with `N`.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dialled = Arc::new(AtomicUsize::new(0));
        let counter = dialled.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
                let mut request = [0; 8];
                socket.read_exact(&mut request).unwrap();
                socket.write_all(b"N").unwrap();
            }
        });
        let state = AppState::new();
        state
            .lock()
            .unwrap()
            .set_available_connections(vec![ConnectionConfig {
                name: "verified".into(),
                url: format!("postgres://u:s3cret@127.0.0.1:{port}/db"),
                tls: Some(TlsConfig::default()),
            }]);
        let rt = tokio::runtime::Runtime::new().unwrap();

        dial(&rt, &state, ConnectTarget::Saved("verified".into()));
        let retry = {
            let mut s = state.lock().unwrap();
            assert_eq!(
                s.schema_connect_error_kind,
                Some(ConnectErrorKind::Tls),
                "{:?}",
                s.schema_connect_error
            );
            s.available_connections.clear();
            assert!(s.retry_connection());
            s.pending_reconnect.take().expect("a retry")
        };
        dial(&rt, &state, retry);

        let s = state.lock().unwrap();
        let error = s.schema_connect_error.clone().expect("refused");
        assert!(error.contains("`verified` is gone"), "{error}");
        assert_eq!(dialled.load(Ordering::SeqCst), 1);
    }

    /// A state with a tab open, which keeps a handshake from reading the disk.
    fn state_with_a_tab() -> Arc<std::sync::Mutex<AppState>> {
        let state = AppState::new();
        state.lock().unwrap().tabs.push(TabEntry {
            name: "t.sql".into(),
            content: None,
            last_accessed: None,
            cursor: None,
            dirty: false,
            connection: None,
        });
        state
    }

    fn connection(name: &str, url: &str) -> ConnectionConfig {
        ConnectionConfig {
            name: name.into(),
            url: url.into(),
            tls: None,
        }
    }

    /// A config dir for the tests that write connection files. The first call
    /// wins for the process.
    fn use_temp_config_dir() {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let dir = tempfile::tempdir().expect("config tempdir");
            sqeel_core::config::set_config_dir_override(dir.path().to_path_buf());
            dir
        });
    }

    /// Save a connection through the form, without the handshake that queues.
    fn save(state: &Arc<std::sync::Mutex<AppState>>, name: &str, url: &str) {
        let mut s = state.lock().unwrap();
        s.add_connection_name = name.into();
        s.add_connection_url = url.into();
        s.save_new_connection().expect("saved");
        s.pending_reconnect = None;
    }

    /// Delete the first connection of the switcher, as two presses of `d` do.
    fn delete_first_connection(state: &Arc<std::sync::Mutex<AppState>>) {
        let mut s = state.lock().unwrap();
        s.delete_selected_connection().expect("armed");
        s.delete_selected_connection().expect("deleted");
    }

    fn pool_of(state: &Arc<std::sync::Mutex<AppState>>, name: &str) -> Arc<DbConnection> {
        let s = state.lock().unwrap();
        s.connection_registry[name].conn.clone().expect("a pool")
    }

    /// Delete the `sqls` config a handshake queued, as no TUI takes it here.
    fn discard_sqls(state: &Arc<std::sync::Mutex<AppState>>) {
        if let Some(config) = state.lock().unwrap().pending_sqls_config.take() {
            let _ = std::fs::remove_file(config);
        }
    }

    /// Wait for the last holder of a connection to drop it.
    fn wait_until_gone(rt: &tokio::runtime::Runtime, held: &std::sync::Weak<DbConnection>) {
        rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while held.strong_count() > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the executor and the loader let the connection go");
        });
    }

    #[test]
    fn of_two_connections_to_one_url_the_chosen_one_is_registered() {
        let state = state_with_a_tab();
        state.lock().unwrap().set_available_connections(vec![
            connection("first", "sqlite::memory:"),
            connection("second", "sqlite::memory:"),
        ]);
        let rt = tokio::runtime::Runtime::new().unwrap();

        dial(&rt, &state, ConnectTarget::Saved("second".into()));
        discard_sqls(&state);

        let s = state.lock().unwrap();
        assert_eq!(s.active_connection.as_deref(), Some("second"));
        assert!(s.connection_registry.contains_key("second"));
    }

    #[test]
    fn a_deleted_connection_lets_its_pool_go() {
        use_temp_config_dir();
        let state = state_with_a_tab();
        save(&state, "doomed", "sqlite::memory:");
        let rt = tokio::runtime::Runtime::new().unwrap();
        dial(&rt, &state, ConnectTarget::Saved("doomed".into()));
        discard_sqls(&state);
        let pool = pool_of(&state, "doomed");

        delete_first_connection(&state);

        assert!(state.lock().unwrap().query_tx.is_none());
        assert!(
            rt.block_on(pool.execute_with_limit("SELECT 1", 1)).is_err(),
            "nothing more goes over it"
        );
        let held = Arc::downgrade(&pool);
        drop(pool);
        wait_until_gone(&rt, &held);
    }

    #[test]
    fn a_replaced_connections_loader_leaves_the_sidebar_alone() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = |file: &str| format!("sqlite://{}", dir.path().join(file).display());
        rt.block_on(async {
            let db = DbConnection::connect(&url("old.db"), None)
                .await
                .expect("a new file");
            db.execute_with_limit("CREATE TABLE old_only (x)", 1)
                .await
                .expect("a table");
        });
        let state = state_with_a_tab();
        state
            .lock()
            .unwrap()
            .set_available_connections(vec![connection("moved", &url("old.db"))]);
        dial(&rt, &state, ConnectTarget::Saved("moved".into()));
        let (old_loads, old_pool) = {
            let s = state.lock().unwrap();
            let handles = &s.connection_registry["moved"];
            let pool = handles.conn.as_ref().expect("a pool");
            (handles.schema_load_tx.clone(), Arc::downgrade(pool))
        };

        // The name now goes elsewhere, and a new pool is registered under it.
        state.lock().unwrap().available_connections = vec![connection("moved", &url("new.db"))];
        dial(&rt, &state, ConnectTarget::Saved("moved".into()));
        discard_sqls(&state);
        state.lock().unwrap().merge_db_list(&["main".into()]);
        // A load the old loader has yet to serve.
        old_loads
            .try_send(SchemaLoadRequest::Tables { db: "main".into() })
            .expect("the old loader runs");
        drop(old_loads);
        wait_until_gone(&rt, &old_pool);

        let s = state.lock().unwrap();
        assert!(
            s.schema_nodes
                .iter()
                .all(|n| matches!(n, SchemaNode::Database { tables, .. } if tables.is_empty())),
            "the old connection's tables reached the sidebar"
        );
    }

    #[test]
    fn a_delete_closes_the_url_session_that_took_its_table() {
        use_temp_config_dir();
        let state = state_with_a_tab();
        save(&state, "prod", "sqlite://never-dialled.db");
        let target = ConnectTarget::for_url(
            &state.lock().unwrap().available_connections,
            Some("prod"),
            "sqlite::memory:",
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        dial(&rt, &state, target);
        discard_sqls(&state);
        let session = state.lock().unwrap().active_connection.clone();
        let session = session.expect("connected");
        let pool = pool_of(&state, &session);

        delete_first_connection(&state);

        {
            let s = state.lock().unwrap();
            assert!(!s.connection_registry.contains_key(&session));
            assert!(s.query_tx.is_none());
        }
        assert!(rt.block_on(pool.execute_with_limit("SELECT 1", 1)).is_err());
    }

    #[test]
    fn a_switch_to_a_connection_sqls_cannot_serve_stops_it() {
        let state = state_with_a_tab();
        state.lock().unwrap().set_available_connections(vec![
            connection("lite", "sqlite::memory:"),
            connection("duck", "duckdb::memory:"),
        ]);
        let rt = tokio::runtime::Runtime::new().unwrap();
        dial(&rt, &state, ConnectTarget::Saved("lite".into()));
        let queued = state.lock().unwrap().pending_sqls_config.clone();
        let queued = queued.expect("a config for sqls");

        dial(&rt, &state, ConnectTarget::Saved("duck".into()));

        let s = state.lock().unwrap();
        assert_eq!(s.active_connection.as_deref(), Some("duck"));
        assert_eq!(s.pending_sqls_stop, Some(SqlsStop::Closed));
        assert_eq!(s.pending_sqls_config, None);
        assert!(!queued.exists(), "it can hold a password");
    }

    #[test]
    fn version_flag_returns_pkg_version() {
        let cmd = Args::command();
        let version = cmd.render_version();
        assert!(
            version.contains(env!("CARGO_PKG_VERSION")),
            "render_version output {version:?} missing CARGO_PKG_VERSION"
        );
    }

    #[test]
    fn long_help_contains_ascii_art() {
        let mut cmd = Args::command();
        let help = cmd.render_long_help().to_string();
        assert!(
            help.contains(include_str!("art.txt")),
            "long_help missing embedded art.txt block; got:\n{help}"
        );
    }

    #[test]
    fn long_help_contains_pkg_version() {
        let mut cmd = Args::command();
        let help = cmd.render_long_help().to_string();
        assert!(
            help.contains(env!("CARGO_PKG_VERSION")),
            "long_help missing CARGO_PKG_VERSION; got:\n{help}"
        );
    }

    /// `--completions` and `--man` print and exit, so anything beside them
    /// would be silently ignored.
    #[test]
    fn completions_and_man_take_no_other_argument() {
        for args in [
            &["sqeel", "--completions", "bash", "--man"][..],
            &["sqeel", "--man", "--sandbox"],
            &["sqeel", "--completions", "bash", "--url", "sqlite://x.db"],
        ] {
            let Err(err) = Args::try_parse_from(args) else {
                panic!("{args:?} was accepted");
            };
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{args:?}"
            );
        }
    }

    #[test]
    fn sanitize_cell_neutralizes_escape_sequences() {
        assert_eq!(sanitize_cell("plain"), "plain");
        assert_eq!(sanitize_cell("a\tb"), "a\tb"); // tab is kept
        assert_eq!(sanitize_cell("\u{1b}"), "\u{241b}"); // ESC → ␛
        assert_eq!(sanitize_cell("\0"), "\u{2400}"); // NUL → ␀
        assert_eq!(sanitize_cell("\u{7f}"), "\u{2421}"); // DEL → ␡
        assert_eq!(sanitize_cell("\u{9b}"), "\u{fffd}"); // C1 CSI → replacement
        // A full OSC 52 clipboard-write sequence carries no ESC bytes.
        let seq = "\u{1b}]52;c;TUlTQ0g=\u{1b}\\";
        let out = sanitize_cell(seq);
        assert!(!out.contains('\u{1b}'), "ESC survived: {out:?}");
        assert_eq!(out.chars().count(), seq.chars().count()); // width preserved
    }

    #[test]
    fn a_connection_opened_by_url_is_not_named_after_its_password() {
        for url in [
            "postgres://u:s3cret@h/db",
            "postgres://u@h/db?password=s3cret",
        ] {
            let name = ConnectTarget::for_url(&[], None, url)
                .dial(&[])
                .expect("an unsaved URL")
                .name;
            assert!(!name.contains("s3cret"), "{name}");
            assert!(!sanitize_conn_slug(&name).contains("s3cret"), "{name}");
        }
    }

    #[test]
    fn mask_db_url_password_postgres_with_password() {
        let url = "postgres://user:secretpass@localhost:5432/mydb";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, "postgres://user:***@localhost:5432/mydb");
        assert!(!masked.contains("secretpass"));
    }

    #[test]
    fn mask_db_url_password_mysql_with_password() {
        let url = "mysql://root:hunter2@127.0.0.1/shop";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, "mysql://root:***@127.0.0.1/shop");
        assert!(!masked.contains("hunter2"));
    }

    #[test]
    fn mask_db_url_password_no_password_returns_original() {
        let url = "postgres://user@localhost/mydb";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, url);
    }

    #[test]
    fn mask_db_url_password_percent_encoded() {
        // `Url::password()` returns the encoded slice, which the replacen
        // matches — encoded passwords are masked too.
        let url = "postgres://alice:p%40ss@dbhost/db";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, "postgres://alice:***@dbhost/db");
        assert!(!masked.contains("p%40ss"));
    }

    #[test]
    fn mask_db_url_password_sqlite_path_unchanged() {
        let url = "sqlite:///tmp/sqeel.db";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, url);
    }

    #[test]
    fn mask_db_url_password_malformed_returns_original() {
        let url = "not a url at all !!!";
        let masked = mask_db_url_password(url);
        assert_eq!(masked, url);
    }

    #[test]
    fn persist_result_off_lock_writes_result_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        // SAFETY: single test in this process sets XDG_DATA_HOME.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", dir.path());
        }
        let result = sqeel_core::state::QueryResult {
            columns: vec!["col".into()],
            rows: vec![vec![Some("val".into())]],
            col_widths: vec![],
            limited: false,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("rt");
        let filename = rt
            .block_on(persist_result_off_lock("ran_on_conn", "SELECT 1", &result))
            .expect("persist should succeed");
        let results = dir.path().join("sqeel").join("results");
        assert!(
            results.join("ran_on_conn").join(&filename).exists(),
            "result must be filed under the connection it ran on"
        );
    }
}
