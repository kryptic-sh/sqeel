use crate::completion_ctx::CompletionCtx;
use crate::config::ConnectionConfig;
use crate::ddl::DdlEffect;
use crate::highlight::{
    Dialect,
    HighlightSpan,
};
use crate::lsp::Diagnostic;
use crate::persistence;
use crate::schema::{
    SchemaNode,
    SchemaTreeItem,
    collect_expanded_paths,
    expand_path,
    find_cursor_by_path,
    flatten_all,
    flatten_tree,
    path_to_string,
    restore_expanded_paths,
    toggle_node,
};
use lsp_types::DiagnosticSeverity;
use std::collections::HashSet;
use std::sync::atomic::{
    AtomicU16,
    Ordering,
};
use std::sync::{
    Arc,
    Mutex,
};
use std::time::{
    Instant,
    SystemTime,
};

mod connection_store;
mod sqls;
mod target;

pub use sqls::SqlsStop;
pub use target::{
    ConnectTarget,
    Dial,
    saved_for,
};

impl AppState {
    /// True iff a single query or batch is currently running against
    /// the DB. Used to gate the Ctrl-C cancel keybinding — outside a
    /// running query Ctrl-C falls through to other handlers.
    pub fn query_in_flight(&self) -> bool {
        self.batch_in_progress
            || self
                .result_tabs
                .iter()
                .any(|t| matches!(t.kind, ResultsPane::Loading))
    }

    /// Signal the executor to cancel the currently running query (or
    /// the rest of the running batch). Called by the TUI on Ctrl-C /
    /// `:cancel`. Safe to call when no query is in flight — the flag
    /// is cleared by the executor at the start of the next request.
    pub fn cancel_current_query(&self) {
        self.cancel_control.cancel();
    }
}

/// Per-query cancellation handle. Set once at startup + shared
/// between the TUI and the query executor. The TUI flips the flag on
/// user cancel (Ctrl-C / `:cancel`) and wakes every waiter; the
/// executor re-sets between requests so a cancel doesn't leak into
/// the next query.
#[derive(Default)]
pub struct CancelControl {
    flag: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelControl {
    /// Flip the flag on + wake every current waiter. Safe to call
    /// while no waiters are listening; the flag stays set until the
    /// next [`reset`].
    pub fn cancel(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Clear the flag. The executor calls this at the start of each
    /// request so a stale cancel (pressed while idle) doesn't
    /// immediately abort the next query.
    pub fn reset(&self) {
        self.flag.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Future that resolves when [`cancel`] is called. Picks up a
    /// cancel that was signalled before the await started, so there's
    /// no lost-wake race when the executor enters the select.
    pub async fn cancelled(&self) {
        loop {
            if self.is_cancelled() {
                return;
            }
            self.notify.notified().await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

/// A tab-content load that [`AppState::switch_to_tab`] deferred
/// because the tab's cached content wasn't in memory. The TUI drives
/// the actual `persistence::load_query` on a blocking task so slow
/// filesystems don't freeze the render loop, then ships the loaded
/// content back via [`AppState::apply_loaded_tab_content`].
#[derive(Debug, Clone)]
pub struct PendingTabLoad {
    pub tab_index: usize,
    pub name: String,
}

/// A staged write produced by [`AppState::prepare_save_active_tab`] /
/// [`AppState::prepare_save_all_dirty`]. The disk-write step is held
/// off so the caller can run [`commit`](PendingSave::commit) on a
/// blocking task and keep the event loop responsive during large
/// writes; once the commit succeeds the caller should invoke
/// [`AppState::mark_tab_saved`] with `tab_index` to clear the dirty
/// flag.
#[derive(Debug, Clone)]
pub struct PendingSave {
    pub name: String,
    pub content: String,
    pub tab_index: Option<usize>,
}

impl PendingSave {
    /// Write the staged content to disk. Pure I/O — safe to run on
    /// `tokio::task::spawn_blocking` so the TUI loop doesn't stall on
    /// multi-megabyte buffers over slow filesystems.
    pub fn commit(&self) -> std::io::Result<()> {
        persistence::save_query(&self.name, &self.content)
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

/// Channel handles for one live connection: the query executor's inbox
/// and its lazy schema loader's inbox. Held in
/// `AppState::connection_registry`; dropping them ends the tasks.
#[derive(Clone)]
pub struct ConnHandles {
    pub query_tx: tokio::sync::mpsc::Sender<QueryRequest>,
    pub schema_load_tx: tokio::sync::mpsc::Sender<SchemaLoadRequest>,
    /// The pool both tasks use, closed when the connection is edited or
    /// deleted. `None` where there is none to close.
    pub conn: Option<Arc<crate::db::DbConnection>>,
    /// The saved connection whose settings the pool was dialled with, which
    /// for a `--url` is not the name it is registered under.
    pub tls_of: Option<String>,
}

/// In-memory sidebar snapshot for a connection the user switched away
/// from. Restored (instead of refetched) when a tab bound to that
/// connection becomes active again; the TTL machinery re-fetches stale
/// subtrees after restore, so the tree comes back instantly and still
/// converges to fresh data.
pub struct SchemaSnapshot {
    nodes: Vec<SchemaNode>,
    cursor: usize,
    databases_loaded_at: Option<Instant>,
}

/// One open editor tab. Content is lazily loaded and evicted after 5 min of inactivity.
#[derive(Debug, Clone)]
pub struct TabEntry {
    pub name: String,
    pub content: Option<String>,
    pub last_accessed: Option<Instant>,
    /// Last-known editor cursor `(row, col)` (0-based). Restored on tab switch
    /// and persisted in session.toml across restarts.
    pub cursor: Option<(usize, usize)>,
    /// True when the in-memory content differs from the on-disk file.
    pub dirty: bool,
    /// Named connection this tab is bound to. `None` = follow whatever
    /// connection is currently active (legacy behaviour). Running a query
    /// from a bound tab uses that connection's executor; switching to a
    /// bound tab makes its connection active.
    pub connection: Option<String>,
}

impl TabEntry {
    fn new(name: String) -> Self {
        Self {
            name,
            content: None,
            last_accessed: None,
            cursor: None,
            dirty: false,
            connection: None,
        }
    }
    fn open(name: String, content: String) -> Self {
        Self {
            name,
            content: Some(content),
            last_accessed: Some(Instant::now()),
            cursor: None,
            dirty: false,
            connection: None,
        }
    }
}

// Re-exported so app code can keep `use sqeel_core::state::{KeybindingMode, VimMode}`.
pub use hjkl_engine::VimMode;
pub use sqeel_config::KeybindingMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddConnectionField {
    #[default]
    Name,
    Url,
    Password,
    /// Path to a PEM-encoded CA root certificate.
    CaCert,
    /// Path to a PEM-encoded client certificate (mutual TLS).
    ClientCert,
    /// Path to the private key matching `ClientCert`.
    ClientKey,
    /// Toggle between `Full` and `Skip` certificate verification.
    VerifyMode,
}

/// Returns `true` when `url`'s scheme is one that supports TLS configuration
/// (mysql, mariadb, postgres, postgresql). SQLite and DuckDB don't have
/// network TLS, so we skip the TLS fields for those schemes.
pub(crate) fn url_supports_tls(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or("");
    matches!(scheme, "mysql" | "mariadb" | "postgres" | "postgresql")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverEdge {
    FirstRow,
    LastRow,
    RowStart,
    RowEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Focus {
    #[default]
    Editor,
    Schema,
    Results,
    /// LSP hover popup with a tabular payload. While focused the user
    /// can navigate cells, select, and yank — same idiom as the
    /// results pane. Esc returns to the previous focus.
    Hover,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    /// Row cells; `None` is SQL NULL (serializes as JSON `null`).
    /// Use [`cell_display`] for the user-facing string.
    pub rows: Vec<Vec<Option<String>>>,
    #[serde(skip)]
    pub col_widths: Vec<u16>,
    /// True when the auto-LIMIT rewrite was applied AND the row count hit
    /// the cap — i.e. the result is likely truncated. Drives the "first N
    /// rows" marker in the results title.
    #[serde(default)]
    pub limited: bool,
}

/// User-facing text for a result cell: the value, or the `NULL`
/// sentinel for SQL NULL. The single place that decides how NULL reads.
pub fn cell_display(cell: &Option<String>) -> &str {
    cell.as_deref().unwrap_or("NULL")
}

/// Walk the grid (row-major, `cols` columns) from `cur`, testing each
/// cell's display text (via [`cell_display`]) for a case-insensitive
/// `needle_lc` match, and return the first match. `forward` picks the
/// step direction (`+1` vs `-1` modulo the cell count, wrapping around
/// the grid end); `skip_current` starts one cell past `cur` so repeated
/// find doesn't re-hit the current match. Shared by the results-pane and
/// hover find scans so `/` behaves identically in both.
fn find_in_grid(
    rows: &[Vec<Option<String>>],
    cols: usize,
    cur: (usize, usize),
    needle_lc: &str,
    forward: bool,
    skip_current: bool,
) -> Option<(usize, usize)> {
    let total = rows.len() * cols;
    let start = cur.0 * cols + cur.1;
    let step = if forward { 1 } else { total - 1 };
    let skip = if skip_current { 1 } else { 0 };
    for i in skip..total {
        let probe = (start + i * step) % total;
        let row = probe / cols;
        let col = probe % cols;
        let cell = rows.get(row).and_then(|r| r.get(col));
        if let Some(v) = cell
            && contains_lowercase(cell_display(v), needle_lc)
        {
            return Some((row, col));
        }
    }
    None
}

/// Case-insensitive `haystack.to_lowercase().contains(needle_lc)` without
/// allocating: lowercases haystack chars lazily as the needle is walked, so
/// multi-char Unicode lowercase expansions (e.g. `İ` → `i̇`) still match.
///
/// `needle_lc` is expected to already be lowercased (the caller lowercases
/// the `/` input once), matching the old
/// `haystack.to_lowercase().contains(needle_lc)` semantics.
fn contains_lowercase(haystack: &str, needle_lc: &str) -> bool {
    if needle_lc.is_empty() {
        return true;
    }
    // The lowered string is the concatenation of every char's lowercase
    // expansion, and a substring may begin at ANY char of it — including
    // mid-expansion — so every (hay char, expansion offset) is a candidate
    // start. For each, walk the needle against the lazily generated
    // expansion stream from that point.
    for (start_byte, hc) in haystack.char_indices() {
        for offset in 0..hc.to_lowercase().count() {
            let mut rest = haystack[start_byte..].chars();
            rest.next(); // discard `hc` itself; its expansion is seeded below
            let mut stream = hc
                .to_lowercase()
                .skip(offset)
                .chain(rest.flat_map(char::to_lowercase));
            let mut matched = true;
            for nc in needle_lc.chars() {
                match stream.next() {
                    Some(sc) if sc == nc => {}
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                return true;
            }
        }
    }
    false
}

/// Replace the passwords in `url` with `***` for display (status bar,
/// connection switcher).
pub use sqeel_config::{
    mask_connection_name,
    mask_url_password as mask_db_url_password,
};

impl QueryResult {
    pub fn compute_col_widths(&mut self) {
        self.col_widths = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, col)| {
                let max_data = self
                    .rows
                    .iter()
                    .map(|row| row.get(i).map(|s| cell_display(s).len()).unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                (col.len().max(max_data) + 2).min(u16::MAX as usize) as u16
            })
            .collect();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResultsPane {
    #[default]
    Empty,
    Loading,
    Results(QueryResult),
    Error(String),
    /// The user cancelled this query mid-flight (Ctrl-C / `:cancel`).
    Cancelled,
    /// This query never ran — an earlier statement in the batch failed
    /// (with `stop_on_error`) or the batch was cancelled before reaching it.
    Skipped,
    /// Statement that doesn't return a result set — INSERT/UPDATE/
    /// DELETE/CREATE/DROP/etc. `verb` is the leading SQL keyword
    /// (uppercase) so the renderer can distinguish DML ("3 rows
    /// affected") from DDL ("OK"). `rows_affected` comes straight
    /// from sqlx; DDL typically reports 0 here, which we suppress
    /// in the render layer.
    NonQuery {
        verb: String,
        rows_affected: u64,
    },
}

/// One entry in the results pane's tab bar — the query that produced it and
/// either a result set, an error, or a loading placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultsTab {
    pub query: String,
    pub kind: ResultsPane,
    /// Per-tab vertical scroll position; preserved across tab switches.
    pub scroll: usize,
    /// Per-tab horizontal column scroll position.
    pub col_scroll: usize,
    /// On-disk filename under `~/.local/share/sqeel/results/<conn>/` once a
    /// successful result is persisted. `None` for error/loading/cancelled tabs
    /// or until the result is saved.
    pub saved_filename: Option<String>,
    /// Per-tab cursor position inside the results pane. Reset to `Query` on
    /// creation; survives scroll + tab switches so returning users land where
    /// they left off.
    pub cursor: ResultsCursor,
    /// Active visual selection anchor + mode in the body. `None` means no
    /// selection. Entered with `V` (line) or `Ctrl-V` (block) when the
    /// cursor is on a Header / Cell. Exits on `Esc`, `v`, `V`, `Ctrl-V`,
    /// or after a yank.
    pub selection: Option<ResultsSelection>,
}

/// A rectangular / line-wise selection in the results body. Both
/// `anchor` and `cursor` live in `(row, col)` coordinates; `row` is the
/// body row index (0 = first data row, no header). `mode` picks whether
/// the column range spans both corners (Block) or the full row (Line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResultsSelection {
    pub anchor: (usize, usize),
    pub mode: ResultsSelectionMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultsSelectionMode {
    /// `V` — full row, from first to last column.
    Line,
    /// `Ctrl-V` — rectangle between anchor and cursor.
    Block,
}

/// What the results-pane cursor currently highlights. Shared across all three
/// variants (Results/Error/Cancelled) so `y` can yank whatever is under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResultsCursor {
    #[default]
    Query,
    /// Column name in the header row (Results pane only).
    Header(usize),
    /// Data cell in the body (Results pane only).
    Cell { row: usize, col: usize },
    /// Numbered line of the message body (Error / Cancelled panes).
    MessageLine(usize),
}

/// Bump `col_scroll` so column `col` lies inside a viewport of width `width`
/// cells, given `col_widths` (plus the 1-cell `│` separator between columns).
/// Leaves `col_scroll` unchanged if already visible. Shared between results
/// pane and hover popup so both clamp identically.
pub(crate) fn scroll_cols_into_view_slice(
    col_widths: &[u16],
    col_scroll: &mut usize,
    col: usize,
    width: u16,
) {
    if col < *col_scroll {
        *col_scroll = col;
        return;
    }
    if width == 0 || col_widths.is_empty() {
        return;
    }
    // Shrink col_scroll until the cursor column's right edge fits in the
    // viewport. Each column contributes its width plus a 1-cell separator
    // (except after the final column, but over-counting by 1 is safe).
    loop {
        let used: u32 = col_widths
            .iter()
            .skip(*col_scroll)
            .take(col + 1 - *col_scroll)
            .map(|&w| w as u32 + 1)
            .sum();
        if used <= width as u32 || *col_scroll >= col {
            break;
        }
        *col_scroll += 1;
    }
}

/// Walk columns from `col_scroll`, accumulating each column's width
/// plus the 1-cell separator, until the accumulated width covers
/// `rel_x`. Returns the column under `rel_x`, or `None`. Shared
/// between the results pane and hover popup click handlers.
fn col_at_x(col_widths: &[u16], col_scroll: usize, rel_x: u32, col_count: usize) -> Option<usize> {
    let mut acc: u32 = 0;
    let mut col = col_scroll;
    while col < col_count {
        let w = col_widths.get(col).copied().unwrap_or(0) as u32 + 1;
        if rel_x < acc + w {
            return Some(col);
        }
        acc += w;
        col += 1;
    }
    None
}

/// Step a drag cursor one cell toward the edge the pointer crossed
/// (up/left saturate, down/right clamp to the grid bounds). Shared
/// between the results pane and hover popup drag handlers.
fn drag_step_toward_edge(
    (row, col): (usize, usize),
    (mx, my): (u16, u16),
    (body_x, body_y, body_w, body_h): (u16, u16, u16, u16),
    row_count: usize,
    col_count: usize,
) -> (usize, usize) {
    let mut row = row;
    let mut col = col;
    if my < body_y {
        row = row.saturating_sub(1);
    } else if my >= body_y + body_h {
        row = (row + 1).min(row_count.saturating_sub(1));
    }
    if mx < body_x {
        col = col.saturating_sub(1);
    } else if mx >= body_x + body_w {
        col = (col + 1).min(col_count.saturating_sub(1));
    }
    (row, col)
}

/// A query request sent over the executor channel — single statement or batch.
#[derive(Debug, Clone)]
pub enum QueryRequest {
    /// Single query with the result tab index to update when done.
    Single(String, usize),
    /// Batch of queries with the starting result tab index to update sequentially.
    Batch(Vec<String>, usize),
}

/// Lazy-load request for the schema sidebar. Sent to the background loader
/// when the user expands a node we haven't fetched yet.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SchemaLoadRequest {
    /// Fetch the database list and merge it into the tree.
    Databases,
    /// Fetch the table list for `db` and merge it into that db's table vec.
    Tables { db: String },
    /// Fetch column metadata for `db.table`.
    Columns { db: String, table: String },
}

/// A single entry in the query history, with its original content and a wall-clock
/// timestamp so the TUI picker can display relative ages ("2m ago", "yesterday").
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub query: String,
    pub timestamp: SystemTime,
    /// Connection that ran the query (per-connection history). Recall
    /// paths only surface entries matching the active connection.
    pub connection: Option<String>,
}

/// Memoized per-context completion pool: (schema_gen, ctx, names, lowered).
/// `None` until first use; only the empty-prefix path reads or writes it.
type CompletionPool = Option<(u64, CompletionCtx, Arc<Vec<String>>, Arc<Vec<String>>)>;

/// Schema-order snapshot of one table for the K-hover fast path, indexed by
/// lowercase name. Rebuilt with the schema cache so hover resolution is O(1)
/// instead of scanning every db × table with a per-name lowercase alloc.
struct TableHoverIndex {
    db: String,
    columns_loaded: bool,
    /// (name, type_name, is_pk, nullable) in schema column order.
    columns: Vec<(String, String, bool, bool)>,
}

#[derive(Default)]
pub struct AppState {
    pub editor_content: Arc<String>,
    /// True once the TUI has pushed the live editor buffer into
    /// `editor_content`. Before this, `editor_content` holds the default empty
    /// string and must not be mistaken for user-authored content.
    pub editor_content_synced: bool,
    pub tabs: Vec<TabEntry>,
    pub active_tab: usize,
    /// Set when the active tab changes; TUI drains this to reload the editor.
    pub tab_content_pending: Option<String>,
    /// Set alongside `tab_content_pending` when switching tabs; TUI drains this
    /// to restore the editor cursor. `(row, col)` 0-based.
    pub tab_cursor_pending: Option<(usize, usize)>,
    pub keybinding_mode: KeybindingMode,
    pub vim_mode: VimMode,
    pub focus: Focus,
    pub result_tabs: Vec<ResultsTab>,
    pub active_result_tab: usize,
    /// Whether a run-all batch should stop on the first query error.
    pub stop_on_error: bool,
    /// Auto-LIMIT applied to bare SELECT/WITH statements (0 disables).
    /// From `editor.default_row_limit`; consumed by the query executor.
    pub default_row_limit: usize,
    /// Set while a run-all batch is in progress.
    pub batch_in_progress: bool,
    pub editor_ratio: f32,
    pub lsp_diagnostics: Vec<Diagnostic>,
    pub highlight_spans: Vec<HighlightSpan>,
    pub completions: Vec<String>,
    pub show_completions: bool,
    pub completion_cursor: usize,
    /// LSP hover payload for the `K` binding. `Some` while the popup
    /// is visible; cleared by Esc or any cursor-moving keystroke so the
    /// overlay doesn't drift away from the symbol it described.
    pub hover_text: Option<String>,
    /// Tabular payload parsed out of a markdown-table hover response.
    /// When `Some` the popup renders as a navigable grid (reuses the
    /// results-pane rendering + cursor idiom); otherwise the text form
    /// above is shown as styled markdown.
    pub hover_table: Option<QueryResult>,
    /// Cursor inside `hover_table`. Always a `Cell` when active — the
    /// popup never surfaces a `Query` / `Header` / `MessageLine`
    /// position, which keeps nav code simple.
    pub hover_cursor: ResultsCursor,
    /// Optional visual selection inside the hover grid. Mirrors the
    /// results-pane `ResultsSelection` so `V` / `v` / `Ctrl-V` / `y`
    /// behave identically.
    pub hover_selection: Option<ResultsSelection>,
    /// Row scroll offset for the hover grid (rows above this aren't
    /// rendered). Kept in sync with cursor row by `ensure_hover_visible`.
    pub hover_scroll: usize,
    /// Column scroll offset for the hover grid — same semantics as
    /// `results_col_scroll` on a result tab.
    pub hover_col_scroll: usize,
    /// Focus that was active when the hover grid opened. Esc restores
    /// it so the user lands back on whatever pane they were driving.
    pub hover_prev_focus: Option<Focus>,
    /// True while the hover popup is awaiting the LSP response. Lets
    /// the render path show a spinner instead of blank chrome when
    /// the server takes a beat (common on first request / cold sqls).
    pub hover_loading: bool,
    /// Schema lookup the K binding queued — `(db, table)`. Loop
    /// resolves it once the lazy column load reports back, then
    /// installs the cached table view so the popup transitions from
    /// loading → grid without an LSP round-trip.
    pub hover_pending_table: Option<(String, String)>,
    /// Height of the hover popup's body area (rows currently visible
    /// between the header separator and the popup's bottom padding).
    /// Published by the render path each frame so nav helpers can
    /// clamp the row scroll offset when the cursor leaves the window.
    pub hover_body_height: AtomicU16,
    /// Width of the hover popup's body area in terminal cells. Feeds
    /// the column-scroll clamp so `l` past the right edge advances
    /// `hover_col_scroll` instead of parking the cursor off-screen.
    pub hover_body_width: AtomicU16,
    /// Terminal-space (x, y) of the hover body's top-left cell.
    /// Published by the render path so the mouse click handler can
    /// translate a click inside the popup into a (row, col) on the
    /// underlying grid.
    pub hover_body_x: AtomicU16,
    pub hover_body_y: AtomicU16,
    pub active_connection: Option<String>,
    /// SQL dialect of the current connection. Drives per-dialect
    /// keyword highlighting; `Generic` before any connection opens.
    pub active_dialect: Dialect,
    /// Populated by [`switch_to_tab`] when the target tab's content
    /// isn't cached. The TUI runs the disk read off the render loop,
    /// then calls [`apply_loaded_tab_content`] so the editor swaps in
    /// the real content once the load finishes.
    pub pending_tab_load: Option<PendingTabLoad>,
    /// When a connection resolves we write a sqls config file from its
    /// URL and park the path here. The TUI main loop takes it, restarts
    /// the LSP with `--config=<path>`, so sqls can emit schema-aware
    /// diagnostics instead of running blind.
    pub pending_sqls_config: Option<std::path::PathBuf>,
    /// Set where the running `sqls` is to be stopped, as it may not stay on
    /// its connection. The TUI main loop takes it.
    pub pending_sqls_stop: Option<SqlsStop>,
    pub status_message: Option<String>,
    /// A message the user must not miss, such as where a password was saved.
    /// Shown in place of `status_message`, which background work overwrites,
    /// until the next key press.
    pub notice: Option<String>,
    pub schema_nodes: Vec<SchemaNode>,
    pub schema_cursor: usize,
    pub schema_loading: bool,
    /// True while the async DB handshake is in flight. Distinct from
    /// `schema_loading` (which covers schema-node fetching after the
    /// connect succeeds) so the sidebar can render "Connecting…" vs
    /// "Loading…" separately.
    pub schema_connecting: bool,
    /// Last connection error message — set when `connect_and_spawn`
    /// fails so the sidebar can show "Connection failed" instead of a
    /// stuck "Loading…" placeholder. Sidebar shows the short form;
    /// the full message stays here for the details popup. Cleared on
    /// a successful connect or when the user switches connections.
    pub schema_connect_error: Option<String>,
    /// Classified kind of the last connect failure. Drives the
    /// short headline in the sidebar ("Auth failed" vs "Host not
    /// found" etc); `None` falls back to a generic "Connection
    /// failed". Cleared in lockstep with `schema_connect_error`.
    pub schema_connect_error_kind: Option<crate::db::ConnectErrorKind>,
    /// What the last failed handshake dialled. Stashed alongside
    /// `schema_connect_error` so `retry_connection` can re-issue
    /// the handshake without round-tripping through the switcher.
    pub schema_connect_target: Option<ConnectTarget>,
    /// Toggled on when the user presses Enter (or clicks) the
    /// "Connection failed" placeholder. The render layer paints a
    /// modal with the full `schema_connect_error` text; Esc closes.
    pub show_connect_error_popup: bool,
    /// Live-connection registry: one executor + schema-loader pair per
    /// named connection, kept alive for the whole session so switching
    /// tabs between connections is a channel swap, not a reconnect, and
    /// in-flight queries on other connections keep running.
    pub connection_registry: std::collections::HashMap<String, ConnHandles>,
    /// Sidebar snapshots for connections the user switched away from,
    /// keyed by connection name. Bounded by the number of configured
    /// connections; in-memory only.
    pub schema_snapshots: std::collections::HashMap<String, SchemaSnapshot>,
    /// Set by the executor when a query finishes; cleared by the run loop after redraw.
    pub results_dirty: bool,
    schema_items_cache: Vec<SchemaTreeItem>,
    all_schema_items_cache: Vec<SchemaTreeItem>,
    /// Pre-lowered labels parallel to `all_schema_items_cache` — the schema
    /// filter matches against these instead of lowercasing every label per frame.
    all_schema_items_lowered: Vec<String>,
    /// Sorted, deduplicated identifier names for completion. Rebuilt on schema changes
    /// so hot-path completion submissions only clone an `Arc`.
    schema_identifier_cache: Arc<Vec<String>>,
    /// Bumped by every schema-node mutation (`mark_schema_cache_dirty`) and by
    /// `rebuild_schema_cache`, so completion pools memoized on it never go stale
    /// when the schema tree changes.
    schema_gen: u64,
    /// Lowercased parallel to `schema_identifier_cache` — the completion thread
    /// filters against this instead of lowercasing every name per keystroke.
    schema_identifier_cache_lowered: Arc<Vec<String>>,
    /// K-hover fast path: lowercase table name → schema-order table snapshot.
    /// Rebuilt with the schema cache so hover resolution is O(1) instead of
    /// scanning every db × table with a per-name lowercase alloc.
    schema_table_index: std::collections::HashMap<String, TableHoverIndex>,
    /// Memoized per-context completion pool — see [`CompletionPool`].
    completion_pool: CompletionPool,
    /// Set by schema mutators that want to defer the O(N log N) cache rebuild.
    /// Consumers call `rebuild_schema_cache_if_dirty` once per tick.
    pub schema_cache_dirty: bool,
    /// True while a spawn_blocking rebuild is in flight. Guards the
    /// main loop from spawning duplicate rebuilds while one is running
    /// against a now-stale snapshot.
    pub schema_rebuild_in_flight: bool,
    pub query_history: Vec<HistoryEntry>,
    pub history_cursor: Option<usize>,
    // Connection switcher
    pub available_connections: Vec<ConnectionConfig>,
    pub show_connection_switcher: bool,
    pub connection_switcher_cursor: usize,
    /// The handshake queued for the watcher loop to make.
    pub pending_reconnect: Option<ConnectTarget>,
    /// Two-step delete arm: when `Some(name)`, the next `d`/Enter on
    /// the same selection commits the delete. Movement, Esc, or
    /// switching modals clears it. Drives the "Delete `{name}`? …"
    /// confirmation on the message line.
    pub connection_delete_armed: Option<String>,
    // Add/edit connection dialog
    pub show_add_connection: bool,
    pub add_connection_name: String,
    pub add_connection_url: String,
    /// Password field in the add/edit connection dialog. On save it goes to
    /// the OS keyring, or into the URL in the connection file when the keyring
    /// cannot take it.
    pub add_connection_password: String,
    pub add_connection_field: AddConnectionField,
    /// Caret position (char index) within the active add-connection field.
    pub add_connection_name_cursor: usize,
    pub add_connection_url_cursor: usize,
    /// Caret position within the password field.
    pub add_connection_password_cursor: usize,
    /// Path to a PEM-encoded CA root certificate (TLS field).
    pub add_connection_ca_cert: String,
    pub add_connection_ca_cert_cursor: usize,
    /// Path to a PEM-encoded client certificate for mutual TLS.
    pub add_connection_client_cert: String,
    pub add_connection_client_cert_cursor: usize,
    /// Path to the private key matching `add_connection_client_cert`.
    pub add_connection_client_key: String,
    pub add_connection_client_key_cursor: usize,
    /// TLS certificate verification mode toggle (no cursor — it's a toggle).
    /// `None`, the start of a new connection, saves no `verify_mode`: the URL's
    /// own parameters then apply, or `Full` once a certificate path is given.
    /// Only relevant when the URL scheme supports TLS.
    pub add_connection_verify_mode: Option<sqeel_config::TlsVerifyMode>,
    /// Validation / save error to render inside the add/edit
    /// connection popup. Cleared when the popup is opened, when the
    /// user edits any field (so the message doesn't outlive the
    /// state that produced it), and on a successful save.
    pub add_connection_error: Option<String>,
    /// Original name when editing an existing connection (None when adding new).
    pub edit_connection_original_name: Option<String>,
    // Help overlay
    pub show_help: bool,
    pub help_scroll: u16,
    // Debug mode — enabled via --debug CLI flag
    pub debug_mode: bool,
    pub lsp_available: bool,
    pub lsp_binary: String,
    // Live query channel — set by the binary when connected
    pub query_tx: Option<tokio::sync::mpsc::Sender<QueryRequest>>,
    /// Shared cancel signal for the active single / batch query.
    /// The TUI flips it on user cancel; the executor aborts the
    /// current sqlx future via `tokio::select!` and skips any
    /// remaining queries in the batch.
    pub cancel_control: std::sync::Arc<CancelControl>,
    /// Lazy schema-load channel — set by the binary when connected. Toggling a
    /// sidebar node into an expanded state posts a request here so the loader
    /// fetches tables/columns on demand instead of eagerly up front.
    /// Bounded (capacity 64) to prevent OOM from burst expansions.
    pub schema_load_tx: Option<tokio::sync::mpsc::Sender<SchemaLoadRequest>>,
    /// In-flight lazy schema loads. Bumped on send, decremented by the loader
    /// when each request finishes. Drives the sidebar spinner.
    pub schema_pending_loads: usize,
    /// Currently-in-flight load requests. Entries are added on send and
    /// removed when the loader calls `finish_schema_load(&req)`. Used to
    /// dedup bursts of requests (e.g. typing `db.` fires every keystroke)
    /// without blocking future refreshes once a load completes.
    pub schema_loads_inflight: HashSet<SchemaLoadRequest>,
    /// When the top-level database list was last loaded this session. `None`
    /// means not yet loaded. Used alongside `schema_ttl` to drive periodic
    /// refreshes of the sidebar root.
    pub databases_loaded_at: Option<Instant>,
    /// Cached schema TTL. `Duration::ZERO` disables automatic refreshes.
    pub schema_ttl: std::time::Duration,
    /// Schema sidebar search query — persisted to session so it survives app restart.
    pub schema_search_query: Option<String>,
    /// Last-rendered viewport size of the results body, written by the TUI on
    /// each draw so cursor-nav helpers can scroll the viewport to follow the
    /// cursor when it moves off-screen. Atomics so the draw path (which only
    /// has a shared ref) can update them without taking a mutable lock.
    pub results_body_rows: AtomicU16,
    pub results_body_width: AtomicU16,
    /// Terminal-space top-left of the results body area. Published on
    /// every draw so the mouse handler can translate clicks into
    /// grid (row, col) without re-computing layout.
    pub results_body_x: AtomicU16,
    pub results_body_y: AtomicU16,
    /// Visible row count of the schema list viewport, written by the TUI on
    /// every draw so cursor-nav helpers can scroll the viewport without needing
    /// the height plumbed through.
    pub schema_viewport_rows: AtomicU16,
    /// Top item index currently shown in the schema list. Decoupled from the
    /// cursor so the mouse wheel can scroll without dragging the selection.
    pub schema_scroll_offset: usize,
    /// Credentials loaded from `~/.pgpass` (or `$PGPASSFILE`) at startup.
    /// Empty when no file exists or the file has insecure permissions.
    pub pgpass_entries: Vec<sqeel_config::PgpassEntry>,
    /// Whether the pgpass credential picker dialog is open.
    pub show_pgpass_picker: bool,
    /// Selected row in the pgpass picker.
    pub pgpass_picker_cursor: usize,
}

/// Display width per column (longest cell in char count + 2 padding) for a
/// table's header and rows. Uses `chars().count()` — char semantics, not byte
/// `.len()` — so non-ASCII cells size correctly; `QueryResult::compute_col_widths`
/// is byte-based and must not be used here.
fn grid_col_widths(header: &[String], rows: &[Vec<String>]) -> Vec<u16> {
    let mut col_widths: Vec<u16> = header
        .iter()
        .map(|c| (c.chars().count() as u16).saturating_add(2))
        .collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let w = (cell.chars().count() as u16).saturating_add(2);
            if w > col_widths[i] {
                col_widths[i] = w;
            }
        }
    }
    col_widths
}

impl AppState {
    pub fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            editor_ratio: 1.0,
            stop_on_error: true,
            default_row_limit: crate::db::DEFAULT_ROW_LIMIT,
            ..Default::default()
        }))
    }

    pub fn apply_editor_config(&mut self, cfg: &crate::config::EditorConfig) {
        self.stop_on_error = cfg.stop_on_error;
        self.schema_ttl = std::time::Duration::from_secs(cfg.schema_ttl_secs);
        self.default_row_limit = cfg.default_row_limit;
    }

    fn rebuild_schema_cache(&mut self) {
        self.schema_items_cache = flatten_tree(&self.schema_nodes);
        self.all_schema_items_cache = flatten_all(&self.schema_nodes);
        self.all_schema_items_lowered = self
            .all_schema_items_cache
            .iter()
            .map(|it| it.label.trim().to_lowercase())
            .collect();
        let mut ids = Vec::new();
        let mut stack: Vec<&SchemaNode> = self.schema_nodes.iter().collect();
        while let Some(node) = stack.pop() {
            ids.push(node.name().to_owned());
            match node {
                SchemaNode::Database { tables, .. } => stack.extend(tables.iter()),
                SchemaNode::Table { columns, .. } => stack.extend(columns.iter()),
                SchemaNode::Column { .. } => {}
                SchemaNode::Index { .. } => {}
                SchemaNode::ForeignKey { .. } => {}
            }
        }
        ids.sort();
        ids.dedup();
        self.schema_identifier_cache = Arc::new(ids);
        self.schema_identifier_cache_lowered = Arc::new(
            self.schema_identifier_cache
                .iter()
                .map(|i| i.to_lowercase())
                .collect(),
        );
        // K-hover fast path: lowercase table name → table snapshot, first-wins
        // in schema order (matching the linear scans this replaces).
        let mut table_index: std::collections::HashMap<String, TableHoverIndex> =
            std::collections::HashMap::new();
        for node in &self.schema_nodes {
            let SchemaNode::Database {
                name: db, tables, ..
            } = node
            else {
                continue;
            };
            for t in tables {
                let SchemaNode::Table {
                    name: tname,
                    columns,
                    columns_loaded_at,
                    ..
                } = t
                else {
                    continue;
                };
                table_index
                    .entry(tname.to_lowercase())
                    .or_insert(TableHoverIndex {
                        db: db.clone(),
                        columns_loaded: columns_loaded_at.is_some(),
                        columns: columns
                            .iter()
                            .filter_map(|c| {
                                if let SchemaNode::Column {
                                    name,
                                    type_name,
                                    nullable,
                                    is_pk,
                                } = c
                                {
                                    Some((name.clone(), type_name.clone(), *is_pk, *nullable))
                                } else {
                                    None
                                }
                            })
                            .collect(),
                    });
            }
        }
        self.schema_table_index = table_index;
        self.schema_gen += 1;
        // Schema changed — any memoized non-Any pool is stale.
        self.completion_pool = None;
        self.schema_cache_dirty = false;
    }

    /// Mark caches stale without doing the work. The next
    /// `rebuild_schema_cache_if_dirty` call (typically once per TUI tick) coalesces
    /// many mutations into a single rebuild.
    fn mark_schema_cache_dirty(&mut self) {
        self.schema_cache_dirty = true;
        self.schema_gen += 1;
    }

    pub fn rebuild_schema_cache_if_dirty(&mut self) {
        if self.schema_cache_dirty {
            self.rebuild_schema_cache();
        }
    }

    /// If a rebuild is needed and none is already in flight, mark the
    /// in-flight flag + clear the dirty flag (we're snapshotting NOW;
    /// any further mutations will re-dirty), and hand back a clone of
    /// `schema_nodes` for the caller to flatten off the render loop.
    /// Returns `None` otherwise so the caller skips spawning.
    pub fn schema_snapshot_for_rebuild(&mut self) -> Option<Vec<SchemaNode>> {
        if !self.schema_cache_dirty || self.schema_rebuild_in_flight {
            return None;
        }
        self.schema_rebuild_in_flight = true;
        self.schema_cache_dirty = false;
        Some(self.schema_nodes.clone())
    }

    /// Install the caches computed off-main-loop by
    /// [`schema_snapshot_for_rebuild`]'s consumer. Clears the
    /// in-flight flag so a subsequent mutation can kick another rebuild.
    pub fn apply_schema_cache_rebuild(
        &mut self,
        items: Vec<SchemaTreeItem>,
        all: Vec<SchemaTreeItem>,
        ids: Vec<String>,
    ) {
        self.schema_items_cache = items;
        self.all_schema_items_cache = all;
        self.all_schema_items_lowered = self
            .all_schema_items_cache
            .iter()
            .map(|it| it.label.trim().to_lowercase())
            .collect();
        // The items cache was replaced wholesale, so the render-side schema
        // filter cache keyed on `schema_gen` must invalidate. The completion
        // pools' extra invalidation is harmless: the non-Any pools derive from
        // `schema_nodes`, which this call doesn't change, so they rebuild to
        // the same values.
        self.schema_gen += 1;
        self.schema_identifier_cache = Arc::new(ids);
        self.schema_identifier_cache_lowered = Arc::new(
            self.schema_identifier_cache
                .iter()
                .map(|i| i.to_lowercase())
                .collect(),
        );
        self.schema_rebuild_in_flight = false;
    }

    /// Active result tab's pane (or `Empty` if no tabs).
    pub fn results(&self) -> &ResultsPane {
        static EMPTY: ResultsPane = ResultsPane::Empty;
        self.result_tabs
            .get(self.active_result_tab)
            .map(|t| &t.kind)
            .unwrap_or(&EMPTY)
    }

    pub fn active_result(&self) -> Option<&ResultsTab> {
        self.result_tabs.get(self.active_result_tab)
    }

    pub fn active_result_mut(&mut self) -> Option<&mut ResultsTab> {
        self.result_tabs.get_mut(self.active_result_tab)
    }

    pub fn has_results(&self) -> bool {
        !self.result_tabs.is_empty()
    }

    pub fn results_scroll(&self) -> usize {
        self.active_result().map(|t| t.scroll).unwrap_or(0)
    }

    /// Returns the DDL payload when the active tab is a `SHOW CREATE ...`
    /// result (single row, ≥2 cols — the last column holds the DDL text).
    /// Used by the renderer and scroll logic to treat it as a text block
    /// rather than a 1-row table.
    pub fn active_ddl_text(&self) -> Option<&str> {
        let tab = self.active_result()?;
        if !crate::highlight::is_show_create(&tab.query) {
            return None;
        }
        match &tab.kind {
            ResultsPane::Results(r) if r.rows.len() == 1 && r.columns.len() >= 2 => {
                r.rows[0].last().map(cell_display)
            }
            _ => None,
        }
    }

    pub fn results_col_scroll(&self) -> usize {
        self.active_result().map(|t| t.col_scroll).unwrap_or(0)
    }

    /// Append a new result tab.
    pub fn push_result_tab(&mut self, query: String, kind: ResultsPane) {
        let tab = ResultsTab {
            query,
            kind,
            scroll: 0,
            col_scroll: 0,
            saved_filename: None,
            cursor: ResultsCursor::default(),
            selection: None,
        };
        self.result_tabs.push(tab);
        self.active_result_tab = self.result_tabs.len() - 1;
        self.editor_ratio = 0.5;
    }

    /// Push a loading placeholder tab immediately after syntax check passes.
    /// Returns the index so the executor can replace it when done.
    pub fn push_loading_tab(&mut self, query: String) -> usize {
        let tab = ResultsTab {
            query,
            kind: ResultsPane::Loading,
            scroll: 0,
            col_scroll: 0,
            saved_filename: None,
            cursor: ResultsCursor::default(),
            selection: None,
        };
        self.result_tabs.push(tab);
        let idx = self.result_tabs.len() - 1;
        self.active_result_tab = idx;
        self.editor_ratio = 0.5;
        idx
    }

    /// Replace a loading tab at `idx` with the final result or error.
    pub fn finish_result_tab(&mut self, idx: usize, kind: ResultsPane) {
        if let Some(tab) = self.result_tabs.get_mut(idx) {
            tab.kind = kind;
            tab.cursor = ResultsCursor::Query;
        }
    }

    /// Begin a run-all batch: returns the index where the first batch tab will land.
    pub fn start_batch(&mut self) -> usize {
        self.batch_in_progress = true;
        self.result_tabs.len()
    }

    /// End the current batch and focus the first batch tab.
    pub fn end_batch(&mut self, batch_start: usize) {
        self.batch_in_progress = false;
        if batch_start < self.result_tabs.len() {
            self.active_result_tab = batch_start;
        } else if !self.result_tabs.is_empty() {
            self.active_result_tab = self.result_tabs.len() - 1;
        }
        self.editor_ratio = 0.5;
    }

    pub fn next_result_tab(&mut self) {
        if self.result_tabs.is_empty() {
            return;
        }
        self.active_result_tab = (self.active_result_tab + 1) % self.result_tabs.len();
        self.clamp_results_cursor();
    }

    pub fn prev_result_tab(&mut self) {
        if self.result_tabs.is_empty() {
            return;
        }
        self.active_result_tab = if self.active_result_tab == 0 {
            self.result_tabs.len() - 1
        } else {
            self.active_result_tab - 1
        };
        self.clamp_results_cursor();
    }

    /// Replace single-query result. Wraps `push_result_tab` for the test API.
    pub fn set_results(&mut self, mut result: QueryResult) {
        result.compute_col_widths();
        self.push_result_tab(String::new(), ResultsPane::Results(result));
    }

    pub fn set_error(&mut self, msg: String) {
        self.push_result_tab(String::new(), ResultsPane::Error(msg));
    }

    pub fn dismiss_results(&mut self) {
        self.result_tabs.clear();
        self.active_result_tab = 0;
        self.editor_ratio = 1.0;
    }

    pub fn scroll_results_down(&mut self) {
        let max = if let Some(ddl) = self.active_ddl_text() {
            ddl.lines().count().saturating_sub(1)
        } else {
            match self.active_result().map(|t| &t.kind) {
                Some(ResultsPane::Results(r)) => r.rows.len().saturating_sub(1),
                _ => 0,
            }
        };
        if let Some(t) = self.active_result_mut()
            && t.scroll < max
        {
            t.scroll += 1;
        }
    }

    pub fn scroll_results_up(&mut self) {
        if let Some(t) = self.active_result_mut() {
            t.scroll = t.scroll.saturating_sub(1);
        }
    }

    pub fn scroll_results_right(&mut self) {
        let max = if let Some(ddl) = self.active_ddl_text() {
            ddl.lines()
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(0)
                .saturating_sub(1)
        } else {
            match self.active_result().map(|t| &t.kind) {
                Some(ResultsPane::Results(r)) => r.columns.len().saturating_sub(1),
                _ => 0,
            }
        };
        if let Some(t) = self.active_result_mut()
            && t.col_scroll < max
        {
            t.col_scroll += 1;
        }
    }

    pub fn scroll_results_left(&mut self) {
        if let Some(t) = self.active_result_mut() {
            t.col_scroll = t.col_scroll.saturating_sub(1);
        }
    }

    /// Ensure the cursor is a legal position for the active tab (e.g. after
    /// `finish_result_tab` swaps Loading → Error, or the pane kind changes).
    pub fn clamp_results_cursor(&mut self) {
        let Some(tab) = self.result_tabs.get_mut(self.active_result_tab) else {
            return;
        };
        tab.cursor = match (&tab.kind, tab.cursor) {
            (ResultsPane::Results(r), ResultsCursor::Header(c)) => {
                if r.columns.is_empty() {
                    ResultsCursor::Query
                } else {
                    ResultsCursor::Header(c.min(r.columns.len() - 1))
                }
            }
            (ResultsPane::Results(r), ResultsCursor::Cell { row, col }) => {
                if r.rows.is_empty() || r.columns.is_empty() {
                    ResultsCursor::Query
                } else {
                    ResultsCursor::Cell {
                        row: row.min(r.rows.len() - 1),
                        col: col.min(r.columns.len() - 1),
                    }
                }
            }
            (ResultsPane::Error(e), ResultsCursor::MessageLine(i)) => {
                let n = e.lines().count();
                if n == 0 {
                    ResultsCursor::Query
                } else {
                    ResultsCursor::MessageLine(i.min(n - 1))
                }
            }
            (ResultsPane::Cancelled | ResultsPane::Skipped, ResultsCursor::MessageLine(_)) => {
                ResultsCursor::MessageLine(0)
            }
            (ResultsPane::Results(_), ResultsCursor::MessageLine(_))
            | (ResultsPane::Error(_), ResultsCursor::Header(_))
            | (ResultsPane::Error(_), ResultsCursor::Cell { .. })
            | (ResultsPane::Cancelled | ResultsPane::Skipped, ResultsCursor::Header(_))
            | (ResultsPane::Cancelled | ResultsPane::Skipped, ResultsCursor::Cell { .. })
            | (ResultsPane::Empty | ResultsPane::Loading, _) => ResultsCursor::Query,
            (_, c) => c,
        };
        let rows = self.results_body_rows.load(Ordering::Relaxed);
        let width = self.results_body_width.load(Ordering::Relaxed);
        if let Some(tab) = self.result_tabs.get_mut(self.active_result_tab) {
            Self::ensure_cursor_visible(tab, rows, width);
        }
    }

    /// Scroll the body so the cursor is inside the rendered viewport. `rows`
    /// is the visible row count, `width` is the body width in cells. Falls
    /// back to safe defaults when the TUI hasn't rendered yet.
    fn ensure_cursor_visible(tab: &mut ResultsTab, rows: u16, width: u16) {
        let rows = if rows == 0 { 10 } else { rows as usize };
        match tab.cursor {
            ResultsCursor::Cell { row, col } => {
                if row < tab.scroll {
                    tab.scroll = row;
                } else if row >= tab.scroll + rows {
                    tab.scroll = row + 1 - rows;
                }
                if let ResultsPane::Results(r) = &tab.kind {
                    scroll_cols_into_view_slice(&r.col_widths, &mut tab.col_scroll, col, width);
                }
            }
            ResultsCursor::Header(col) => {
                if let ResultsPane::Results(r) = &tab.kind {
                    scroll_cols_into_view_slice(&r.col_widths, &mut tab.col_scroll, col, width);
                }
            }
            ResultsCursor::MessageLine(line) => {
                if line < tab.scroll {
                    tab.scroll = line;
                } else if line >= tab.scroll + rows {
                    tab.scroll = line + 1 - rows;
                }
            }
            _ => {}
        }
    }

    fn with_active_tab<F: FnOnce(&mut ResultsTab)>(&mut self, f: F) {
        let rows = self.results_body_rows.load(Ordering::Relaxed);
        let width = self.results_body_width.load(Ordering::Relaxed);
        if let Some(t) = self.result_tabs.get_mut(self.active_result_tab) {
            f(t);
            Self::ensure_cursor_visible(t, rows, width);
        }
    }

    pub fn results_cursor_down(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(r), ResultsCursor::Query) if !r.columns.is_empty() => {
                    ResultsCursor::Header(0)
                }
                (ResultsPane::Results(r), ResultsCursor::Header(c)) if !r.rows.is_empty() => {
                    ResultsCursor::Cell { row: 0, col: c }
                }
                (ResultsPane::Results(r), ResultsCursor::Cell { row, col })
                    if row + 1 < r.rows.len() =>
                {
                    ResultsCursor::Cell { row: row + 1, col }
                }
                (ResultsPane::Error(e), ResultsCursor::Query) if e.lines().next().is_some() => {
                    ResultsCursor::MessageLine(0)
                }
                (ResultsPane::Error(e), ResultsCursor::MessageLine(i))
                    if i + 1 < e.lines().count() =>
                {
                    ResultsCursor::MessageLine(i + 1)
                }
                (ResultsPane::Cancelled | ResultsPane::Skipped, ResultsCursor::Query) => {
                    ResultsCursor::MessageLine(0)
                }
                (_, c) => c,
            };
        });
    }

    pub fn results_cursor_up(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(_), ResultsCursor::Header(_)) => ResultsCursor::Query,
                (ResultsPane::Results(_), ResultsCursor::Cell { row: 0, col }) => {
                    ResultsCursor::Header(col)
                }
                (ResultsPane::Results(_), ResultsCursor::Cell { row, col }) => {
                    ResultsCursor::Cell { row: row - 1, col }
                }
                (ResultsPane::Error(_), ResultsCursor::MessageLine(0))
                | (
                    ResultsPane::Cancelled | ResultsPane::Skipped,
                    ResultsCursor::MessageLine(_),
                ) => ResultsCursor::Query,
                (ResultsPane::Error(_), ResultsCursor::MessageLine(i)) => {
                    ResultsCursor::MessageLine(i - 1)
                }
                (_, c) => c,
            };
        });
    }

    pub fn results_cursor_left(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(_), ResultsCursor::Header(c)) if c > 0 => {
                    ResultsCursor::Header(c - 1)
                }
                (ResultsPane::Results(_), ResultsCursor::Cell { row, col }) if col > 0 => {
                    ResultsCursor::Cell { row, col: col - 1 }
                }
                (_, c) => c,
            };
        });
    }

    pub fn results_cursor_right(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(r), ResultsCursor::Header(c)) if c + 1 < r.columns.len() => {
                    ResultsCursor::Header(c + 1)
                }
                (ResultsPane::Results(r), ResultsCursor::Cell { row, col })
                    if col + 1 < r.columns.len() =>
                {
                    ResultsCursor::Cell { row, col: col + 1 }
                }
                (_, c) => c,
            };
        });
    }

    /// `gg` — jump to the first body row, keeping the current column.
    pub fn results_cursor_first_row(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(r), ResultsCursor::Cell { col, .. })
                    if !r.rows.is_empty() =>
                {
                    ResultsCursor::Cell { row: 0, col }
                }
                (ResultsPane::Results(r), ResultsCursor::Header(c)) if !r.rows.is_empty() => {
                    ResultsCursor::Cell { row: 0, col: c }
                }
                (ResultsPane::Error(_) | ResultsPane::Cancelled | ResultsPane::Skipped, _) => {
                    ResultsCursor::MessageLine(0)
                }
                (_, c) => c,
            };
        });
    }

    /// `G` — jump to the last body row, keeping the current column.
    pub fn results_cursor_last_row(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(r), ResultsCursor::Cell { col, .. })
                    if !r.rows.is_empty() =>
                {
                    ResultsCursor::Cell {
                        row: r.rows.len() - 1,
                        col,
                    }
                }
                (ResultsPane::Results(r), ResultsCursor::Header(c)) if !r.rows.is_empty() => {
                    ResultsCursor::Cell {
                        row: r.rows.len() - 1,
                        col: c,
                    }
                }
                (ResultsPane::Error(e), _) => {
                    let n = e.lines().count();
                    if n > 0 {
                        ResultsCursor::MessageLine(n - 1)
                    } else {
                        t.cursor
                    }
                }
                (_, c) => c,
            };
        });
    }

    /// `0` — jump to the first column of the current row.
    pub fn results_cursor_row_start(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(_), ResultsCursor::Header(_)) => ResultsCursor::Header(0),
                (ResultsPane::Results(_), ResultsCursor::Cell { row, .. }) => {
                    ResultsCursor::Cell { row, col: 0 }
                }
                (_, c) => c,
            };
        });
    }

    /// Parse the first GFM table found in a markdown hover payload.
    /// Uses pulldown-cmark so emphasis, inline code, and link text
    /// inside cells get flattened to their underlying text values
    /// rather than leaking markdown delimiters into the grid.
    pub fn parse_hover_table(text: &str) -> Option<QueryResult> {
        use pulldown_cmark::{
            Event,
            Options,
            Parser,
            Tag,
            TagEnd,
        };
        let mut opts = Options::empty();
        opts.insert(Options::ENABLE_TABLES);
        let mut parser = Parser::new_ext(text, opts);

        let mut header: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<String>> = Vec::new();

        // Walk events until we hit a Table start. Everything outside a
        // table is ignored — callers use the full markdown path for
        // non-tabular hover content.
        loop {
            match parser.next()? {
                Event::Start(Tag::Table(_)) => break,
                _ => continue,
            }
        }

        let mut current_row: Vec<String> = Vec::new();
        let mut current_cell = String::new();
        let mut in_cell = false;

        for event in parser.by_ref() {
            match event {
                Event::Start(Tag::TableHead) => current_row.clear(),
                Event::End(TagEnd::TableHead) => {
                    // pulldown-cmark emits TableCells directly inside
                    // TableHead (no wrapping TableRow), so we flush the
                    // accumulated row here.
                    header = std::mem::take(&mut current_row);
                }
                Event::Start(Tag::TableRow) => current_row.clear(),
                Event::End(TagEnd::TableRow) => {
                    rows.push(std::mem::take(&mut current_row));
                }
                Event::Start(Tag::TableCell) => {
                    current_cell.clear();
                    in_cell = true;
                }
                Event::End(TagEnd::TableCell) => {
                    // sqls emits empty cells as a literal "``" (empty
                    // inline-code span), which pulldown-cmark passes
                    // through as Text rather than a Code event. Strip
                    // a surrounding pair of backticks so visually-
                    // empty cells don't render as "``" in the grid.
                    let mut cell = std::mem::take(&mut current_cell).trim().to_string();
                    while cell.starts_with('`') && cell.ends_with('`') && cell.len() >= 2 {
                        cell = cell[1..cell.len() - 1].trim().to_string();
                    }
                    current_row.push(cell);
                    in_cell = false;
                }
                Event::Text(t) if in_cell => current_cell.push_str(&t),
                Event::Code(t) if in_cell => current_cell.push_str(&t),
                Event::SoftBreak | Event::HardBreak if in_cell => current_cell.push(' '),
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }

        if header.is_empty() || rows.is_empty() {
            return None;
        }
        for row in &mut rows {
            row.resize(header.len(), String::new());
        }
        let col_widths = grid_col_widths(&header, &rows);
        // Markdown-sourced tables have no SQL NULLs — every cell is text.
        let rows = rows
            .into_iter()
            .map(|r| r.into_iter().map(Some).collect())
            .collect();
        Some(QueryResult {
            columns: header,
            rows,
            col_widths,
            limited: false,
        })
    }

    /// Locate `name` in the schema tree and return `(db, columns_loaded)`
    /// for the first match. Used by the K hover path to decide whether
    /// to render from cache, queue a column load, or fall back to LSP.
    /// Case-insensitive.
    pub fn find_table(&self, name: &str) -> Option<(String, bool)> {
        let entry = self.schema_table_index.get(&name.to_lowercase())?;
        Some((entry.db.clone(), entry.columns_loaded))
    }

    /// Synthesise a hover table from the schema cache when the word
    /// under the cursor matches a table we've already fetched columns
    /// for. Returns `None` when the name doesn't resolve or the
    /// table's columns haven't been loaded yet — callers fall back
    /// to a real LSP hover in those cases. Case-insensitive.
    pub fn hover_table_from_cache(&self, name: &str) -> Option<QueryResult> {
        let entry = self.schema_table_index.get(&name.to_lowercase())?;
        // Columns must have been fetched already — otherwise we'd render
        // an empty grid. Fall through to LSP in that case.
        if !entry.columns_loaded {
            return None;
        }
        if entry.columns.is_empty() {
            return None;
        }
        let header = vec![
            "Column".into(),
            "Type".into(),
            "PK".into(),
            "Nullable".into(),
        ];
        let rows: Vec<Vec<String>> = entry
            .columns
            .iter()
            .map(|(name, type_name, is_pk, nullable)| {
                vec![
                    name.clone(),
                    type_name.clone(),
                    if *is_pk { "✓" } else { "" }.into(),
                    if *nullable { "✓" } else { "" }.into(),
                ]
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let col_widths = grid_col_widths(&header, &rows);
        // Markdown-sourced tables have no SQL NULLs.
        let rows = rows
            .into_iter()
            .map(|r| r.into_iter().map(Some).collect())
            .collect();
        Some(QueryResult {
            columns: header,
            rows,
            col_widths,
            limited: false,
        })
    }

    /// K-on-table fast path that needs a column fetch: queue a lazy
    /// `SchemaLoadRequest::Columns` and open the popup in a loading
    /// state. The host loop polls `try_install_pending_hover_table`
    /// after each schema_cache_rx drain and swaps to the table view
    /// once columns are populated — saves the LSP round-trip on the
    /// first hover for any table.
    pub fn open_hover_pending_columns(&mut self, db: String, table: String) {
        self.request_schema_load(SchemaLoadRequest::Columns {
            db: db.clone(),
            table: table.clone(),
        });
        self.hover_pending_table = Some((db, table));
        self.open_hover_loading();
    }

    /// Polled by the main loop after each schema cache rebuild.
    /// Returns `true` (and installs the cached table view) once the
    /// pending column load has populated. Caller drops the loading
    /// spinner when this returns `true`.
    pub fn try_install_pending_hover_table(&mut self) -> bool {
        let Some((_, table)) = self.hover_pending_table.clone() else {
            return false;
        };
        if !self.hover_loading {
            // User dismissed the popup before the load returned;
            // drop the pending state so a stale install can't fire
            // on the next schema rebuild.
            self.hover_pending_table = None;
            return false;
        }
        if let Some(t) = self.hover_table_from_cache(&table) {
            self.hover_pending_table = None;
            self.open_hover_table(t);
            return true;
        }
        false
    }

    /// Open the hover popup in a loading state — focus transfers
    /// immediately so the user can see the popup + cancel it with
    /// `Esc` even before the LSP has answered. Payload-install paths
    /// below overwrite the loading flag when the response arrives.
    pub fn open_hover_loading(&mut self) {
        // Don't stomp a previous hover_prev_focus if the user mashes K
        // twice — keep the oldest so the eventual close still lands on
        // the original pane.
        if self.focus != Focus::Hover {
            self.hover_prev_focus = Some(self.focus);
        }
        self.focus = Focus::Hover;
        self.hover_loading = true;
        self.hover_text = None;
        self.hover_table = None;
        self.hover_selection = None;
        self.hover_scroll = 0;
        self.hover_col_scroll = 0;
    }

    /// Install a hover grid and switch focus to `Focus::Hover`. Stashes
    /// the previous focus so Esc can restore it.
    pub fn open_hover_table(&mut self, table: QueryResult) {
        if self.focus != Focus::Hover {
            self.hover_prev_focus = Some(self.focus);
        }
        self.focus = Focus::Hover;
        self.hover_loading = false;
        self.hover_cursor = ResultsCursor::Cell { row: 0, col: 0 };
        self.hover_selection = None;
        self.hover_scroll = 0;
        self.hover_col_scroll = 0;
        self.hover_table = Some(table);
    }

    /// Install a plain-text hover payload and switch focus to
    /// `Focus::Hover`. Markdown rendering happens at draw time; the
    /// popup is scrollable via `j` / `k` while focused, and `Esc`
    /// closes it.
    pub fn open_hover_text(&mut self, text: String) {
        if self.focus != Focus::Hover {
            self.hover_prev_focus = Some(self.focus);
        }
        self.focus = Focus::Hover;
        self.hover_loading = false;
        self.hover_text = Some(text);
        self.hover_table = None;
        self.hover_selection = None;
        self.hover_scroll = 0;
        self.hover_col_scroll = 0;
    }

    /// Close the hover popup and restore focus to wherever `K` was
    /// pressed. Clears both the text and table payloads.
    pub fn close_hover(&mut self) {
        self.hover_loading = false;
        self.hover_text = None;
        self.hover_table = None;
        self.hover_selection = None;
        self.hover_pending_table = None;
        if let Some(prev) = self.hover_prev_focus.take() {
            self.focus = prev;
        }
    }

    /// Move the hover-grid cursor. `dr`/`dc` are deltas (positive =
    /// down / right). Clamped to the grid's bounds; row and column
    /// scroll follow the cursor so it never leaves the popup window.
    pub fn hover_cursor_move(&mut self, dr: i32, dc: i32) {
        let Some(ref t) = self.hover_table else {
            return;
        };
        if t.rows.is_empty() || t.columns.is_empty() {
            return;
        }
        let (row, col) = match self.hover_cursor {
            ResultsCursor::Cell { row, col } => (row as i32, col as i32),
            _ => (0, 0),
        };
        let new_row = (row + dr).clamp(0, t.rows.len() as i32 - 1) as usize;
        let new_col = (col + dc).clamp(0, t.columns.len() as i32 - 1) as usize;
        self.hover_cursor = ResultsCursor::Cell {
            row: new_row,
            col: new_col,
        };
        self.clamp_hover_scroll();
    }

    /// Drag-extended variant of [`Self::results_click_to_cell`] —
    /// when the pointer leaves the body the cursor keeps stepping
    /// toward the edge it crossed, so a drag-select that runs off the
    /// visible area still grows the selection (and auto-scrolls via
    /// `clamp_results_cursor`).
    pub fn results_drag_to_cell(&self, mx: u16, my: u16) -> Option<(usize, usize)> {
        if let Some(cell) = self.results_click_to_cell(mx, my) {
            return Some(cell);
        }
        let tab = self.active_result()?;
        let ResultsPane::Results(r) = &tab.kind else {
            return None;
        };
        if r.rows.is_empty() || r.columns.is_empty() {
            return None;
        }
        let body_x = self.results_body_x.load(Ordering::Relaxed);
        let body_y = self.results_body_y.load(Ordering::Relaxed);
        let body_w = self.results_body_width.load(Ordering::Relaxed);
        let body_h = self.results_body_rows.load(Ordering::Relaxed);
        if body_w == 0 || body_h == 0 {
            return None;
        }
        let (cur_row, cur_col) = match tab.cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            ResultsCursor::Header(c) => (0, c),
            _ => (0, 0),
        };
        Some(drag_step_toward_edge(
            (cur_row, cur_col),
            (mx, my),
            (body_x, body_y, body_w, body_h),
            r.rows.len(),
            r.columns.len(),
        ))
    }

    /// Translate a terminal-space mouse click into a `(row, col)` on
    /// the active results grid. Mirrors [`Self::hover_click_to_cell`]
    /// so both panes share the same click → cell idiom (drag-select,
    /// click-to-cursor, etc.). Returns `None` when the click misses
    /// the body or no results are visible.
    pub fn results_click_to_cell(&self, mx: u16, my: u16) -> Option<(usize, usize)> {
        let tab = self.active_result()?;
        let ResultsPane::Results(r) = &tab.kind else {
            return None;
        };
        let body_x = self.results_body_x.load(Ordering::Relaxed);
        let body_y = self.results_body_y.load(Ordering::Relaxed);
        let body_h = self.results_body_rows.load(Ordering::Relaxed);
        let body_w = self.results_body_width.load(Ordering::Relaxed);
        if body_w == 0 || body_h == 0 {
            return None;
        }
        if mx < body_x || mx >= body_x + body_w || my < body_y || my >= body_y + body_h {
            return None;
        }
        let rel_row = (my - body_y) as usize;
        let row = tab.scroll + rel_row;
        if row >= r.rows.len() {
            return None;
        }
        let rel_x = (mx - body_x) as u32;
        col_at_x(&r.col_widths, tab.col_scroll, rel_x, r.columns.len()).map(|col| (row, col))
    }

    /// Drag-extended variant of [`Self::hover_click_to_cell`] — when
    /// the pointer leaves the body during a mouse drag we step the
    /// cursor (and the scroll offset) one cell toward the edge the
    /// drag is crossing, so the selection keeps growing in that
    /// direction. Returns `None` only when there's no hover grid.
    pub fn hover_drag_to_cell(&self, mx: u16, my: u16) -> Option<(usize, usize)> {
        if let Some(cell) = self.hover_click_to_cell(mx, my) {
            return Some(cell);
        }
        let t = self.hover_table.as_ref()?;
        if t.rows.is_empty() || t.columns.is_empty() {
            return None;
        }
        let body_x = self.hover_body_x.load(Ordering::Relaxed);
        let body_y = self.hover_body_y.load(Ordering::Relaxed);
        let body_w = self.hover_body_width.load(Ordering::Relaxed);
        let body_h = self.hover_body_height.load(Ordering::Relaxed);
        if body_w == 0 || body_h == 0 {
            return None;
        }
        let (cur_row, cur_col) = match self.hover_cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            _ => (0, 0),
        };
        Some(drag_step_toward_edge(
            (cur_row, cur_col),
            (mx, my),
            (body_x, body_y, body_w, body_h),
            t.rows.len(),
            t.columns.len(),
        ))
    }

    /// Translate a terminal-space mouse click into a `(row, col)` on
    /// the hover grid, returning `None` when the click didn't land
    /// inside the body area. Uses the dimensions published by the
    /// render path each frame, plus `hover_scroll` / `hover_col_scroll`
    /// for the current viewport offset.
    pub fn hover_click_to_cell(&self, mx: u16, my: u16) -> Option<(usize, usize)> {
        let t = self.hover_table.as_ref()?;
        let body_x = self.hover_body_x.load(Ordering::Relaxed);
        let body_y = self.hover_body_y.load(Ordering::Relaxed);
        let body_w = self.hover_body_width.load(Ordering::Relaxed);
        let body_h = self.hover_body_height.load(Ordering::Relaxed);
        if body_w == 0 || body_h == 0 {
            return None;
        }
        if mx < body_x || mx >= body_x + body_w || my < body_y || my >= body_y + body_h {
            return None;
        }
        let rel_row = (my - body_y) as usize;
        let row = self.hover_scroll + rel_row;
        if row >= t.rows.len() {
            return None;
        }
        let rel_x = (mx - body_x) as u32;
        col_at_x(&t.col_widths, self.hover_col_scroll, rel_x, t.columns.len()).map(|col| (row, col))
    }

    /// Re-clamp the hover row + column scroll offsets so the cursor
    /// cell stays inside the visible viewport. Published dimensions
    /// come from the render path; if they're 0 (popup hasn't drawn
    /// yet) we leave scroll alone and let the next frame fix it up.
    pub fn clamp_hover_scroll(&mut self) {
        let Some(ref t) = self.hover_table else {
            return;
        };
        let (cur_row, cur_col) = match self.hover_cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            _ => return,
        };
        let rows = self.hover_body_height.load(Ordering::Relaxed) as usize;
        if rows > 0 {
            if cur_row < self.hover_scroll {
                self.hover_scroll = cur_row;
            } else if cur_row >= self.hover_scroll + rows {
                self.hover_scroll = cur_row + 1 - rows;
            }
        }
        let width = self.hover_body_width.load(Ordering::Relaxed);
        if width > 0 {
            scroll_cols_into_view_slice(&t.col_widths, &mut self.hover_col_scroll, cur_col, width);
        }
    }

    /// Jump the hover cursor to the first / last row (`gg` / `G`) or
    /// first / last column (`0` / `$`) of the current row. `which`
    /// selects among them.
    pub fn hover_cursor_edge(&mut self, which: HoverEdge) {
        let Some(ref t) = self.hover_table else {
            return;
        };
        if t.rows.is_empty() || t.columns.is_empty() {
            return;
        }
        let (row, col) = match self.hover_cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            _ => (0, 0),
        };
        self.hover_cursor = match which {
            HoverEdge::FirstRow => ResultsCursor::Cell { row: 0, col },
            HoverEdge::LastRow => ResultsCursor::Cell {
                row: t.rows.len() - 1,
                col,
            },
            HoverEdge::RowStart => ResultsCursor::Cell { row, col: 0 },
            HoverEdge::RowEnd => ResultsCursor::Cell {
                row,
                col: t.columns.len() - 1,
            },
        };
        self.clamp_hover_scroll();
    }

    /// Yank the current hover-cell, or the selection if one is active.
    /// TSV format when the selection covers a rectangle, matching the
    /// results-pane behaviour.
    pub fn hover_yank(&self) -> Option<(String, &'static str)> {
        let t = self.hover_table.as_ref()?;
        if let Some(sel) = self.hover_selection {
            let (ar, ac) = sel.anchor;
            let (cr, cc) = match self.hover_cursor {
                ResultsCursor::Cell { row, col } => (row, col),
                _ => return None,
            };
            let (top, bot) = (ar.min(cr), ar.max(cr));
            let (left, right) = match sel.mode {
                ResultsSelectionMode::Line => (0, t.columns.len().saturating_sub(1)),
                ResultsSelectionMode::Block => (ac.min(cc), ac.max(cc)),
            };
            let label = match sel.mode {
                ResultsSelectionMode::Line => "Rows",
                ResultsSelectionMode::Block => "Block",
            };
            let mut out = String::new();
            for r in top..=bot.min(t.rows.len().saturating_sub(1)) {
                let row = &t.rows[r];
                for c in left..=right.min(row.len().saturating_sub(1)) {
                    if c > left {
                        out.push('\t');
                    }
                    out.push_str(row.get(c).map(cell_display).unwrap_or(""));
                }
                if r < bot.min(t.rows.len() - 1) {
                    out.push('\n');
                }
            }
            return Some((out, label));
        }
        // No selection — yank just the single cell under the cursor.
        if let ResultsCursor::Cell { row, col } = self.hover_cursor {
            let v = t
                .rows
                .get(row)
                .and_then(|r| r.get(col))
                .map(cell_display)
                .unwrap_or_default()
                .to_string();
            return Some((v, "Cell"));
        }
        None
    }

    /// Scan result cells for the first occurrence of `needle` (case-
    /// insensitive) and park the cursor on the matching cell. `forward`
    /// picks the scan direction; `skip_current` starts from the cell
    /// after the cursor (`n` / `N` don't get stuck on their current
    /// match). Wraps around the buffer end. Returns `true` when a match
    /// was found and the cursor moved.
    pub fn results_find(&mut self, needle: &str, forward: bool, skip_current: bool) -> bool {
        if needle.is_empty() {
            return false;
        }
        let needle_lc = needle.to_lowercase();
        let tab_idx = self.active_result_tab;
        let Some(tab) = self.result_tabs.get_mut(tab_idx) else {
            return false;
        };
        let ResultsPane::Results(r) = &tab.kind else {
            return false;
        };
        if r.rows.is_empty() || r.columns.is_empty() {
            return false;
        }
        let total_cols = r.columns.len();
        let (cur_row, cur_col) = match tab.cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            ResultsCursor::Header(c) => (0, c),
            _ => (0, 0),
        };
        if let Some((row, col)) = find_in_grid(
            &r.rows,
            total_cols,
            (cur_row, cur_col),
            &needle_lc,
            forward,
            skip_current,
        ) {
            tab.cursor = ResultsCursor::Cell { row, col };
            return true;
        }
        false
    }

    /// Scan the hover grid for `needle` (case-insensitive), parking
    /// the hover cursor on the first match. Semantics mirror
    /// [`Self::results_find`] so `/` in the popup behaves exactly
    /// like `/` in the results pane.
    pub fn hover_find(&mut self, needle: &str, forward: bool, skip_current: bool) -> bool {
        if needle.is_empty() {
            return false;
        }
        let needle_lc = needle.to_lowercase();
        let hit = {
            let Some(t) = self.hover_table.as_ref() else {
                return false;
            };
            if t.rows.is_empty() || t.columns.is_empty() {
                return false;
            }
            let total_cols = t.columns.len();
            let (cur_row, cur_col) = match self.hover_cursor {
                ResultsCursor::Cell { row, col } => (row, col),
                _ => (0, 0),
            };
            find_in_grid(
                &t.rows,
                total_cols,
                (cur_row, cur_col),
                &needle_lc,
                forward,
                skip_current,
            )
        };
        match hit {
            Some((row, col)) => {
                self.hover_cursor = ResultsCursor::Cell { row, col };
                self.clamp_hover_scroll();
                true
            }
            None => false,
        }
    }

    /// `$` — jump to the last column of the current row.
    pub fn results_cursor_row_end(&mut self) {
        self.with_active_tab(|t| {
            t.cursor = match (&t.kind, t.cursor) {
                (ResultsPane::Results(r), ResultsCursor::Header(_)) if !r.columns.is_empty() => {
                    ResultsCursor::Header(r.columns.len() - 1)
                }
                (ResultsPane::Results(r), ResultsCursor::Cell { row, .. })
                    if !r.columns.is_empty() =>
                {
                    ResultsCursor::Cell {
                        row,
                        col: r.columns.len() - 1,
                    }
                }
                (_, c) => c,
            };
        });
    }

    /// Yank the entire row under the cursor as tab-separated values. Returns
    /// `None` when the active tab isn't a Results pane or has no row selected.
    pub fn results_cursor_yank_row(&self) -> Option<(String, &'static str)> {
        let tab = self.active_result()?;
        let ResultsPane::Results(r) = &tab.kind else {
            return None;
        };
        let row_idx = match tab.cursor {
            ResultsCursor::Cell { row, .. } => row,
            ResultsCursor::Header(_) | ResultsCursor::Query => 0,
            _ => return None,
        };
        let row = r.rows.get(row_idx)?;
        let text = row.iter().map(cell_display).collect::<Vec<_>>().join("\t");
        Some((text, "Row"))
    }

    /// Return the text currently under the results cursor + a short label used
    /// in the toast ("Query", "Column", "Value", "Line").
    pub fn results_cursor_yank(&self) -> Option<(String, &'static str)> {
        let tab = self.active_result()?;
        match (&tab.kind, tab.cursor) {
            (_, ResultsCursor::Query) => Some((tab.query.clone(), "Query")),
            (ResultsPane::Results(r), ResultsCursor::Header(c)) => {
                r.columns.get(c).map(|s| (s.clone(), "Column"))
            }
            (ResultsPane::Results(r), ResultsCursor::Cell { row, col }) => r
                .rows
                .get(row)
                .and_then(|r| r.get(col))
                .map(|s| (cell_display(s).to_string(), "Value")),
            (ResultsPane::Error(e), ResultsCursor::MessageLine(i)) => {
                e.lines().nth(i).map(|s| (s.to_string(), "Line"))
            }
            (ResultsPane::Cancelled, ResultsCursor::MessageLine(_)) => {
                Some(("Query cancelled".to_string(), "Line"))
            }
            (ResultsPane::Skipped, ResultsCursor::MessageLine(_)) => {
                Some(("Skipped after earlier error".to_string(), "Line"))
            }
            _ => None,
        }
    }

    /// Begin a visual-line or visual-block selection in the results body.
    /// Anchors at the current cursor cell; no-op if the cursor isn't on
    /// a Header or Cell (query line / message line selections aren't
    /// meaningful here).
    pub fn results_enter_selection(&mut self, mode: ResultsSelectionMode) {
        let tab_idx = self.active_result_tab;
        let Some(tab) = self.result_tabs.get_mut(tab_idx) else {
            return;
        };
        let (row, col) = match tab.cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            ResultsCursor::Header(c) => (0, c),
            _ => return,
        };
        // If cursor sat on a header, drop to the first body row so the
        // selection lives in the data grid (mirrors how `V` on a non-row
        // line would behave if we had one).
        if matches!(tab.cursor, ResultsCursor::Header(c) if c == col)
            && let ResultsPane::Results(r) = &tab.kind
            && !r.rows.is_empty()
        {
            tab.cursor = ResultsCursor::Cell { row: 0, col };
        }
        tab.selection = Some(ResultsSelection {
            anchor: (row, col),
            mode,
        });
    }

    pub fn results_clear_selection(&mut self) {
        if let Some(tab) = self.result_tabs.get_mut(self.active_result_tab) {
            tab.selection = None;
        }
    }

    /// Current selection bounds as `(top_row, bot_row, left_col, right_col)`,
    /// or `None` if no active selection. For Line mode the column range
    /// spans the entire row regardless of anchor/cursor columns.
    pub fn results_selection_bounds(&self) -> Option<(usize, usize, usize, usize)> {
        let tab = self.active_result()?;
        let sel = tab.selection?;
        let ResultsPane::Results(r) = &tab.kind else {
            return None;
        };
        let (cur_row, cur_col) = match tab.cursor {
            ResultsCursor::Cell { row, col } => (row, col),
            ResultsCursor::Header(c) => (0, c),
            _ => return None,
        };
        let (ar, ac) = sel.anchor;
        let top = ar.min(cur_row);
        let bot = ar.max(cur_row);
        let (left, right) = match sel.mode {
            ResultsSelectionMode::Line => (0, r.columns.len().saturating_sub(1)),
            ResultsSelectionMode::Block => (ac.min(cur_col), ac.max(cur_col)),
        };
        Some((top, bot, left, right))
    }

    /// Yank whatever the current selection covers as TSV (tab between
    /// columns, newline between rows). Returns `None` when no selection
    /// is active. Does not clear the selection — callers usually do that
    /// after consuming the string.
    pub fn results_selection_yank(&self) -> Option<(String, &'static str)> {
        let (top, bot, left, right) = self.results_selection_bounds()?;
        let tab = self.active_result()?;
        let ResultsPane::Results(r) = &tab.kind else {
            return None;
        };
        let label = match tab.selection?.mode {
            ResultsSelectionMode::Line => "Rows",
            ResultsSelectionMode::Block => "Block",
        };
        let mut out = String::new();
        for row_idx in top..=bot.min(r.rows.len().saturating_sub(1)) {
            let row = &r.rows[row_idx];
            let mut first = true;
            for col_idx in left..=right.min(r.columns.len().saturating_sub(1)) {
                if !first {
                    out.push('\t');
                }
                first = false;
                if let Some(cell) = row.get(col_idx) {
                    out.push_str(cell_display(cell));
                }
            }
            if row_idx < bot {
                out.push('\n');
            }
        }
        Some((out, label))
    }

    pub fn set_diagnostics(&mut self, diags: Vec<Diagnostic>) {
        self.lsp_diagnostics = diags;
    }

    pub fn set_highlights(&mut self, spans: Vec<HighlightSpan>) {
        self.highlight_spans = spans;
    }

    pub fn set_completions(&mut self, items: Vec<String>) {
        self.show_completions = !items.is_empty();
        if !items.is_empty() {
            self.completion_cursor = self.completion_cursor.min(items.len().saturating_sub(1));
        }
        self.completions = items;
    }

    pub fn dismiss_completions(&mut self) {
        self.show_completions = false;
        self.completion_cursor = 0;
    }

    pub fn completion_cursor_up(&mut self) {
        self.completion_cursor = self.completion_cursor.saturating_sub(1);
    }

    pub fn completion_cursor_down(&mut self) {
        let max = self.completions.len().saturating_sub(1);
        if self.completion_cursor < max {
            self.completion_cursor += 1;
        }
    }

    /// Return the currently selected completion label, if any.
    pub fn selected_completion(&self) -> Option<&str> {
        self.completions
            .get(self.completion_cursor)
            .map(|s| s.as_str())
    }

    pub fn has_errors(&self) -> bool {
        self.lsp_diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::ERROR)
    }

    /// Add `message` to the notice, after what it already says.
    pub fn add_notice(&mut self, message: String) {
        self.notice = Some(match self.notice.take() {
            Some(notice) => format!("{notice}. {message}"),
            None => message,
        });
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_message = Some(msg.into());
    }

    pub fn clear_status(&mut self) {
        self.status_message = None;
    }

    /// Clear the message line. An armed delete keeps its question.
    pub fn dismiss_messages(&mut self) {
        self.notice = None;
        if self.connection_delete_armed.is_none() {
            self.clear_status();
        }
    }

    /// Context-aware completion candidates. Returns `(names, lowered)` — the
    /// matching names plus a lowercased parallel copy the completion thread
    /// filters against (no per-name lowercase on the hot path). Names match
    /// `prefix` (case-insensitive), scoped to what `ctx` says makes sense at
    /// the cursor.
    ///
    /// - `Qualified { parent }` — children of the named db or table.
    /// - `Table` — table names across all databases.
    /// - `Column { tables }` — columns of those tables (all columns if empty).
    /// - `Any` — every identifier in the tree (original behavior).
    ///
    /// The empty-prefix pool is memoized per `(schema_gen, ctx)`, so the
    /// 75 ms debounce path submits `Arc` clones instead of rebuilding the
    /// pool every keystroke; any schema mutation bumps `schema_gen` and the
    /// next call rebuilds.
    pub fn completions_for_context(
        &mut self,
        ctx: &CompletionCtx,
        prefix: &str,
    ) -> (Arc<Vec<String>>, Arc<Vec<String>>) {
        let p = prefix.to_lowercase();
        let no_prefix = prefix.is_empty();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<String> = Vec::new();
        let push = |name: &str, out: &mut Vec<String>, seen: &mut HashSet<String>| {
            // With an empty prefix every `starts_with` is true, so the
            // per-name lowercase is pure waste — skip it.
            if (no_prefix || name.to_lowercase().starts_with(&p)) && seen.insert(name.to_owned()) {
                out.push(name.to_owned());
            }
        };
        let mut fill = |self_: &Self, out: &mut Vec<String>| {
            match ctx {
                CompletionCtx::Qualified { parent } => {
                    for node in &self_.schema_nodes {
                        if let SchemaNode::Database { name, tables, .. } = node {
                            if name.eq_ignore_ascii_case(parent) {
                                for t in tables {
                                    push(t.name(), out, &mut seen);
                                }
                            }
                            // `parent` might also be a bare table name (no db qualifier).
                            for t in tables {
                                if let SchemaNode::Table {
                                    name: tn, columns, ..
                                } = t
                                    && tn.eq_ignore_ascii_case(parent)
                                {
                                    for c in columns {
                                        push(c.name(), out, &mut seen);
                                    }
                                }
                            }
                        }
                    }
                }
                CompletionCtx::Table => {
                    for node in &self_.schema_nodes {
                        if let SchemaNode::Database { tables, .. } = node {
                            for t in tables {
                                push(t.name(), out, &mut seen);
                            }
                        }
                    }
                }
                CompletionCtx::Column { tables } => {
                    if tables.is_empty() {
                        for node in &self_.schema_nodes {
                            if let SchemaNode::Database { tables: ts, .. } = node {
                                for t in ts {
                                    if let SchemaNode::Table { columns, .. } = t {
                                        for c in columns {
                                            push(c.name(), out, &mut seen);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let wanted: HashSet<String> =
                            tables.iter().map(|t| t.to_lowercase()).collect();
                        for node in &self_.schema_nodes {
                            if let SchemaNode::Database { tables: ts, .. } = node {
                                for t in ts {
                                    if let SchemaNode::Table { name, columns, .. } = t
                                        && wanted.contains(&name.to_lowercase())
                                    {
                                        for c in columns {
                                            push(c.name(), out, &mut seen);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                CompletionCtx::Any => {
                    // The identifier cache is already sorted and deduped
                    // (`rebuild_schema_cache`), so an unfiltered request can be
                    // served by cloning it wholesale — no per-name allocs, no sort.
                    if no_prefix {
                        out.extend(self_.schema_identifier_cache.iter().cloned());
                    } else {
                        for name in self_.schema_identifier_cache.iter() {
                            push(name, out, &mut seen);
                        }
                    }
                }
            }
            out.sort();
        };
        if no_prefix {
            match ctx {
                CompletionCtx::Any => {
                    return (
                        self.schema_identifier_cache.clone(),
                        self.schema_identifier_cache_lowered.clone(),
                    );
                }
                other => {
                    if let Some((cached_gen, cached_ctx, names, lowered)) = &self.completion_pool
                        && *cached_gen == self.schema_gen
                        && cached_ctx == other
                    {
                        return (names.clone(), lowered.clone());
                    }
                    fill(self, &mut out);
                    let lowered: Vec<String> = out.iter().map(|s| s.to_lowercase()).collect();
                    let names = Arc::new(out);
                    let result = (names.clone(), Arc::new(lowered));
                    self.completion_pool =
                        Some((self.schema_gen, other.clone(), names, result.1.clone()));
                    return result;
                }
            }
        }
        fill(self, &mut out);
        let lowered: Vec<String> = out.iter().map(|s| s.to_lowercase()).collect();
        (Arc::new(out), Arc::new(lowered))
    }

    /// Fire any lazy-load requests implied by `ctx` so the completion pool
    /// can fill in on the next tick. Treats stale caches (past the schema
    /// TTL) the same as missing, so long-lived sessions still see fresh
    /// data. Dedup'd via `request_schema_load`.
    pub fn lazy_load_for_context(&mut self, ctx: &CompletionCtx) {
        let ttl = self.schema_ttl;
        match ctx {
            CompletionCtx::Qualified { parent } => {
                // Parent as Database with stale / missing tables.
                let req = self.schema_nodes.iter().find_map(|n| match n {
                    SchemaNode::Database {
                        name,
                        tables_loaded_at,
                        ..
                    } if name.eq_ignore_ascii_case(parent)
                        && !crate::schema::is_fresh(*tables_loaded_at, ttl) =>
                    {
                        Some(SchemaLoadRequest::Tables { db: name.clone() })
                    }
                    _ => None,
                });
                if let Some(req) = req {
                    self.request_schema_load(req);
                    return;
                }
                // Parent as Table with stale / missing columns (bare table reference).
                let req = self.schema_nodes.iter().find_map(|n| match n {
                    SchemaNode::Database {
                        name: db, tables, ..
                    } => tables.iter().find_map(|t| match t {
                        SchemaNode::Table {
                            name,
                            columns_loaded_at,
                            ..
                        } if name.eq_ignore_ascii_case(parent)
                            && !crate::schema::is_fresh(*columns_loaded_at, ttl) =>
                        {
                            Some(SchemaLoadRequest::Columns {
                                db: db.clone(),
                                table: name.clone(),
                            })
                        }
                        _ => None,
                    }),
                    _ => None,
                });
                if let Some(req) = req {
                    self.request_schema_load(req);
                }
            }
            CompletionCtx::Column { tables } => {
                let reqs: Vec<SchemaLoadRequest> = self
                    .schema_nodes
                    .iter()
                    .flat_map(|n| match n {
                        SchemaNode::Database {
                            name: db,
                            tables: ts,
                            ..
                        } => ts
                            .iter()
                            .filter_map(|t| match t {
                                SchemaNode::Table {
                                    name,
                                    columns_loaded_at,
                                    ..
                                } if tables.iter().any(|w| w.eq_ignore_ascii_case(name))
                                    && !crate::schema::is_fresh(*columns_loaded_at, ttl) =>
                                {
                                    Some(SchemaLoadRequest::Columns {
                                        db: db.clone(),
                                        table: name.clone(),
                                    })
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>(),
                        _ => vec![],
                    })
                    .collect();
                self.request_schema_loads(reqs);
            }
            _ => {}
        }
    }

    /// When sidebar search matches a table/database whose children are not yet
    /// loaded, fire lazy-load requests so the filtered tree can populate on the
    /// next tick. Dedup'd via `request_schema_load`.
    pub fn lazy_load_for_schema_search(&mut self, query: &str) {
        if query.is_empty() {
            return;
        }
        let q = query.to_lowercase();
        let ttl = self.schema_ttl;
        let mut reqs: Vec<SchemaLoadRequest> = Vec::new();
        for node in &self.schema_nodes {
            let SchemaNode::Database {
                name: db,
                tables,
                tables_loaded_at,
                ..
            } = node
            else {
                continue;
            };
            let db_matches = crate::schema::label_matches(db, &q);
            if db_matches && !crate::schema::is_fresh(*tables_loaded_at, ttl) {
                reqs.push(SchemaLoadRequest::Tables { db: db.clone() });
            }
            for t in tables {
                let SchemaNode::Table {
                    name: table,
                    columns_loaded_at,
                    ..
                } = t
                else {
                    continue;
                };
                let matches = db_matches || crate::schema::label_matches(table, &q);
                if matches && !crate::schema::is_fresh(*columns_loaded_at, ttl) {
                    reqs.push(SchemaLoadRequest::Columns {
                        db: db.clone(),
                        table: table.clone(),
                    });
                }
            }
        }
        self.request_schema_loads(reqs);
    }

    pub fn visible_schema_items(&self) -> &[SchemaTreeItem] {
        &self.schema_items_cache
    }

    pub fn all_schema_items(&self) -> &[SchemaTreeItem] {
        &self.all_schema_items_cache
    }

    /// Pre-lowered labels parallel to `all_schema_items()` — the schema filter
    /// matches against these instead of lowercasing every label per frame.
    pub fn all_schema_items_lowered(&self) -> &[String] {
        &self.all_schema_items_lowered
    }

    /// Bumped on every schema change (mutations via `mark_schema_cache_dirty`,
    /// cache rebuilds, and `apply_schema_cache_rebuild`). Keys the render-side
    /// schema-filter cache.
    pub fn schema_gen(&self) -> u64 {
        self.schema_gen
    }

    /// Returns path strings for every expanded node, e.g. `["mydb", "mydb/users"]`.
    pub fn schema_expanded_paths(&self) -> Vec<String> {
        collect_expanded_paths(&self.schema_nodes)
    }

    /// Expand nodes from a saved list of path strings.
    pub fn restore_schema_expanded_paths(&mut self, paths: &[String]) {
        restore_expanded_paths(&mut self.schema_nodes, paths);
        self.rebuild_schema_cache();
    }

    /// Returns the path string for the currently selected schema item, e.g. `"mydb/users/id"`.
    pub fn schema_cursor_path_string(&self) -> Option<String> {
        let item = self.schema_items_cache.get(self.schema_cursor)?;
        let path = item.node_path.clone();
        Some(path_to_string(&path, &self.schema_nodes))
    }

    /// Expands ancestor nodes then moves the cursor to the item matching `path_str`.
    /// Returns true if found.
    pub fn restore_schema_cursor_by_path(&mut self, path_str: &str) -> bool {
        expand_path(&mut self.schema_nodes, path_str);
        self.rebuild_schema_cache();
        if let Some(idx) =
            find_cursor_by_path(&self.schema_items_cache, &self.schema_nodes, path_str)
        {
            self.schema_cursor = idx;
            self.ensure_schema_cursor_visible();
            true
        } else {
            false
        }
    }

    pub fn schema_cursor_down(&mut self) {
        let max = self.schema_items_cache.len().saturating_sub(1);
        if self.schema_cursor < max {
            self.schema_cursor += 1;
        }
        self.ensure_schema_cursor_visible();
    }

    pub fn schema_cursor_up(&mut self) {
        self.schema_cursor = self.schema_cursor.saturating_sub(1);
        self.ensure_schema_cursor_visible();
    }

    pub fn schema_cursor_top(&mut self) {
        self.schema_cursor = 0;
        self.schema_scroll_offset = 0;
    }

    pub fn schema_cursor_bottom(&mut self) {
        self.rebuild_schema_cache_if_dirty();
        self.schema_cursor = self.visible_schema_items().len().saturating_sub(1);
        self.ensure_schema_cursor_visible();
    }

    /// After a cursor move, shift `schema_scroll_offset` just enough to keep
    /// the cursor inside the viewport. Needs the TUI's last-rendered viewport
    /// height, which it writes to `schema_viewport_rows`.
    pub fn ensure_schema_cursor_visible(&mut self) {
        let height = self.schema_viewport_rows.load(Ordering::Relaxed) as usize;
        if height == 0 {
            return;
        }
        let item_count = self.schema_items_cache.len();
        if self.schema_cursor < self.schema_scroll_offset {
            self.schema_scroll_offset = self.schema_cursor;
        } else if self.schema_cursor >= self.schema_scroll_offset + height {
            self.schema_scroll_offset = self.schema_cursor + 1 - height;
        }
        let max_offset = item_count.saturating_sub(height);
        if self.schema_scroll_offset > max_offset {
            self.schema_scroll_offset = max_offset;
        }
    }

    /// Scroll the schema viewport by `delta` rows (positive = down). Leaves the
    /// cursor untouched — the mouse wheel should only move the view.
    pub fn scroll_schema_viewport(&mut self, delta: i32) {
        let height = self.schema_viewport_rows.load(Ordering::Relaxed) as usize;
        let item_count = self.schema_items_cache.len();
        let max_offset = item_count.saturating_sub(height.max(1));
        let new =
            (self.schema_scroll_offset as i64 + delta as i64).clamp(0, max_offset as i64) as usize;
        self.schema_scroll_offset = new;
    }

    pub fn schema_toggle_current(&mut self) {
        let path = self
            .schema_items_cache
            .get(self.schema_cursor)
            .map(|item| item.node_path.clone());
        if let Some(path) = path {
            toggle_node(&mut self.schema_nodes, &path);
            self.maybe_lazy_load(&path);
            self.rebuild_schema_cache();
        }
    }

    /// After toggling a node, decide whether we need to fetch its children.
    /// Only fires when the node just expanded AND we haven't loaded that level
    /// in this session yet.
    fn maybe_lazy_load(&mut self, path: &[usize]) {
        let Some(req) = self.lazy_load_request_for_path(path) else {
            return;
        };
        self.request_schema_load(req);
    }

    fn lazy_load_request_for_path(&self, path: &[usize]) -> Option<SchemaLoadRequest> {
        let ttl = self.schema_ttl;
        match path.len() {
            1 => {
                let node = self.schema_nodes.get(path[0])?;
                if let SchemaNode::Database {
                    name,
                    expanded: true,
                    tables_loaded_at,
                    ..
                } = node
                    && !crate::schema::is_fresh(*tables_loaded_at, ttl)
                {
                    return Some(SchemaLoadRequest::Tables { db: name.clone() });
                }
                None
            }
            2 => {
                let db_node = self.schema_nodes.get(path[0])?;
                let (db_name, tables) = match db_node {
                    SchemaNode::Database { name, tables, .. } => (name, tables),
                    _ => return None,
                };
                let table = tables.get(path[1])?;
                if let SchemaNode::Table {
                    name,
                    expanded: true,
                    columns_loaded_at,
                    ..
                } = table
                    && !crate::schema::is_fresh(*columns_loaded_at, ttl)
                {
                    return Some(SchemaLoadRequest::Columns {
                        db: db_name.clone(),
                        table: name.clone(),
                    });
                }
                None
            }
            _ => None,
        }
    }

    /// Send a lazy-load request. Bumps `schema_pending_loads` so the sidebar
    /// shows a spinner until the loader reports back. Dedupes against
    /// `schema_loads_inflight` so bursts of identical requests (autocomplete
    /// hot path) collapse to a single fetch; once the loader finishes the
    /// request is eligible to fire again when data goes stale.
    pub fn request_schema_load(&mut self, req: SchemaLoadRequest) {
        if self.schema_loads_inflight.contains(&req) {
            return;
        }
        if let Some(tx) = &self.schema_load_tx {
            match tx.try_send(req.clone()) {
                Ok(()) => {
                    self.schema_loads_inflight.insert(req);
                    self.schema_pending_loads += 1;
                    self.schema_loading = true;
                }
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    tracing::warn!("schema load channel full; dropping request {:?}", req);
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
    }

    /// Send multiple lazy-load requests, one at a time. Dedup and channel
    /// behaviour are per-request, as in `request_schema_load`.
    pub fn request_schema_loads(&mut self, reqs: Vec<SchemaLoadRequest>) {
        for req in reqs {
            self.request_schema_load(req);
        }
    }

    /// Called by the loader task after each request finishes. Removes the
    /// request from the in-flight set so later TTL-driven refreshes can
    /// re-fire it.
    pub fn finish_schema_load(&mut self, req: &SchemaLoadRequest) {
        self.schema_loads_inflight.remove(req);
        self.schema_pending_loads = self.schema_pending_loads.saturating_sub(1);
        if self.schema_pending_loads == 0 {
            self.schema_loading = false;
        }
    }

    /// Fire refresh requests to pick up schema changes caused by a DDL
    /// statement. Granularity matches the DDL scope: a `DROP DATABASE`
    /// reloads the db list; `CREATE TABLE mydb.foo` reloads just `mydb`'s
    /// tables; `ALTER TABLE foo` refreshes that table's columns.
    /// Unqualified statements fan out across every known database.
    pub fn invalidate_for_ddl(&mut self, effect: &DdlEffect) {
        match effect {
            DdlEffect::Databases => {
                self.request_schema_load(SchemaLoadRequest::Databases);
            }
            DdlEffect::Tables { db: Some(db) } => {
                self.request_schema_load(SchemaLoadRequest::Tables { db: db.clone() });
            }
            DdlEffect::Tables { db: None } => {
                // Unknown which database — refresh the db list, plus tables
                // for every database whose table cache we've populated this
                // session (don't preemptively fetch previously-untouched dbs).
                self.request_schema_load(SchemaLoadRequest::Databases);
                let dbs: Vec<String> = self
                    .schema_nodes
                    .iter()
                    .filter_map(|n| match n {
                        SchemaNode::Database {
                            name,
                            tables_loaded_at: Some(_),
                            ..
                        } => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                for db in dbs {
                    self.request_schema_load(SchemaLoadRequest::Tables { db });
                }
            }
            DdlEffect::Columns {
                db: Some(db),
                table,
            } => {
                self.request_schema_load(SchemaLoadRequest::Columns {
                    db: db.clone(),
                    table: table.clone(),
                });
            }
            DdlEffect::Columns { db: None, table } => {
                let reqs: Vec<SchemaLoadRequest> = self
                    .schema_nodes
                    .iter()
                    .flat_map(|n| match n {
                        SchemaNode::Database {
                            name: db, tables, ..
                        } => tables
                            .iter()
                            .filter_map(|t| match t {
                                SchemaNode::Table { name, .. }
                                    if name.eq_ignore_ascii_case(table) =>
                                {
                                    Some(SchemaLoadRequest::Columns {
                                        db: db.clone(),
                                        table: name.clone(),
                                    })
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>(),
                        _ => vec![],
                    })
                    .collect();
                self.request_schema_loads(reqs);
            }
        }
    }

    /// Fire refresh requests for any cached schema state that has gone past
    /// its TTL. Called periodically from the TUI tick. Cheap enough to run
    /// every second — walks the tree once, only sends for stale + not
    /// already-in-flight nodes.
    pub fn refresh_stale_schema(&mut self) {
        let ttl = self.schema_ttl;
        if ttl.is_zero() {
            return;
        }
        // Root database list — fetch if never loaded or stale.
        if !crate::schema::is_fresh(self.databases_loaded_at, ttl) {
            self.request_schema_load(SchemaLoadRequest::Databases);
        }
        // For nested data, only refresh what was previously fetched. Never
        // pre-fetch tables for a db the user hasn't expanded, or columns for
        // a table we've never loaded.
        let mut reqs: Vec<SchemaLoadRequest> = Vec::new();
        for node in &self.schema_nodes {
            if let SchemaNode::Database {
                name: db,
                tables_loaded_at,
                tables,
                ..
            } = node
            {
                if tables_loaded_at.is_some() && !crate::schema::is_fresh(*tables_loaded_at, ttl) {
                    reqs.push(SchemaLoadRequest::Tables { db: db.clone() });
                }
                for t in tables {
                    if let SchemaNode::Table {
                        name: tn,
                        columns_loaded_at,
                        ..
                    } = t
                        && columns_loaded_at.is_some()
                        && !crate::schema::is_fresh(*columns_loaded_at, ttl)
                    {
                        reqs.push(SchemaLoadRequest::Columns {
                            db: db.clone(),
                            table: tn.clone(),
                        });
                    }
                }
            }
        }
        self.request_schema_loads(reqs);
    }

    pub fn set_schema_nodes(&mut self, nodes: Vec<SchemaNode>) {
        self.schema_nodes = nodes;
        self.schema_cursor = 0;
        self.databases_loaded_at = Some(Instant::now());
        self.rebuild_schema_cache();
    }

    /// Merge a fresh db-name list into the existing tree without dropping
    /// cached tables/columns. Databases in the new list that already exist are
    /// left untouched; databases missing from the new list are removed.
    /// Returns true if anything changed.
    pub fn merge_db_list(&mut self, new_names: &[String]) -> bool {
        use std::collections::{
            HashMap,
            HashSet,
        };
        let new_set: HashSet<&str> = new_names.iter().map(String::as_str).collect();

        let before = self.schema_nodes.len();
        self.schema_nodes.retain(
            |n| matches!(n, SchemaNode::Database { name, .. } if new_set.contains(name.as_str())),
        );
        let mut changed = self.schema_nodes.len() != before;

        let existing: HashSet<String> = self
            .schema_nodes
            .iter()
            .filter_map(|n| match n {
                SchemaNode::Database { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        for name in new_names {
            if !existing.contains(name) {
                self.schema_nodes.push(SchemaNode::Database {
                    name: name.clone(),
                    expanded: false,
                    tables: vec![],
                    tables_loaded_at: None,
                });
                changed = true;
            }
        }

        // Preserve new-list order.
        let pos_map: HashMap<&str, usize> = new_names
            .iter()
            .enumerate()
            .map(|(i, x)| (x.as_str(), i))
            .collect();
        self.schema_nodes
            .sort_by_key(|n| pos_map.get(n.name()).copied().unwrap_or(usize::MAX));

        if changed {
            self.mark_schema_cache_dirty();
        }
        self.databases_loaded_at = Some(Instant::now());
        changed
    }

    /// Replace the table list for a database with a fresh set of names, reusing
    /// existing table nodes (with their columns + expansion state) when names
    /// match. Tables not in `new_names` are dropped.
    pub fn set_db_tables(&mut self, db_name: &str, new_names: &[String]) {
        use std::collections::HashMap;
        let mut changed = false;
        for node in self.schema_nodes.iter_mut() {
            if let SchemaNode::Database {
                name,
                tables: t,
                tables_loaded_at,
                ..
            } = node
                && name == db_name
            {
                let mut existing: HashMap<String, SchemaNode> = std::mem::take(t)
                    .into_iter()
                    .filter_map(|n| match &n {
                        SchemaNode::Table { name, .. } => Some((name.clone(), n)),
                        _ => None,
                    })
                    .collect();
                let merged: Vec<SchemaNode> = new_names
                    .iter()
                    .map(|name| {
                        existing.remove(name).unwrap_or_else(|| SchemaNode::Table {
                            name: name.clone(),
                            expanded: false,
                            columns: vec![],
                            columns_loaded_at: None,
                            indexes: vec![],
                            foreign_keys: vec![],
                            relations_loaded_at: None,
                            indexes_expanded: false,
                            foreign_keys_expanded: false,
                        })
                    })
                    .collect();
                *t = merged;
                *tables_loaded_at = Some(Instant::now());
                changed = true;
                break;
            }
        }
        if changed {
            self.mark_schema_cache_dirty();
        }
    }

    /// Set columns, indexes, and foreign keys for one specific table at once.
    /// Sets `columns_loaded_at` and `relations_loaded_at` to `now`.
    pub fn set_table_relations(
        &mut self,
        db_name: &str,
        table_name: &str,
        columns: Vec<SchemaNode>,
        indexes: Vec<SchemaNode>,
        foreign_keys: Vec<SchemaNode>,
    ) {
        let mut changed = false;
        'outer: for node in self.schema_nodes.iter_mut() {
            if let SchemaNode::Database { name, tables, .. } = node
                && name == db_name
            {
                for table in tables.iter_mut() {
                    if let SchemaNode::Table {
                        name,
                        columns: c,
                        columns_loaded_at,
                        indexes: ix,
                        foreign_keys: fk,
                        relations_loaded_at,
                        ..
                    } = table
                        && name == table_name
                    {
                        *c = columns;
                        *columns_loaded_at = Some(Instant::now());
                        *ix = indexes;
                        *fk = foreign_keys;
                        *relations_loaded_at = Some(Instant::now());
                        changed = true;
                        break 'outer;
                    }
                }
                break;
            }
        }
        if changed {
            self.mark_schema_cache_dirty();
        }
    }

    /// Toggle the Indexes or References subgroup for the table at the current
    /// schema cursor. Reads the `kind` of the focused item to pick which group.
    pub fn schema_toggle_subgroup(&mut self, group: crate::schema::SubGroup) {
        let path = self
            .schema_items_cache
            .get(self.schema_cursor)
            .map(|item| item.node_path.clone());
        if let Some(path) = path {
            crate::schema::toggle_subgroup(&mut self.schema_nodes, &path, group);
            self.rebuild_schema_cache();
        }
    }

    /// If the current item is a ForeignKey, jump the cursor to the referenced
    /// table. Returns `true` if the jump was successful, `false` if the target
    /// table wasn't found in the visible tree.
    pub fn schema_fk_jump(&mut self) -> bool {
        let Some(item) = self.schema_items_cache.get(self.schema_cursor) else {
            return false;
        };
        let crate::schema::SchemaItemKind::ForeignKey { ref_table, .. } = &item.kind else {
            return false;
        };
        let ref_table = ref_table.clone();
        let items = self.schema_items_cache.clone();
        if let Some(idx) = crate::schema::fk_jump_target(&items, &ref_table) {
            self.schema_cursor = idx;
            self.ensure_schema_cursor_visible();
            return true;
        }
        false
    }

    pub fn set_available_connections(&mut self, conns: Vec<ConnectionConfig>) {
        self.available_connections = conns;
        self.connection_switcher_cursor = 0;
    }

    pub fn open_connection_switcher(&mut self) {
        self.show_connection_switcher = true;
        self.connection_switcher_cursor = 0;
        self.disarm_connection_delete();
    }

    pub fn close_connection_switcher(&mut self) {
        self.show_connection_switcher = false;
        self.disarm_connection_delete();
    }

    pub fn switcher_up(&mut self) {
        self.connection_switcher_cursor = self.connection_switcher_cursor.saturating_sub(1);
        self.disarm_connection_delete();
    }

    pub fn switcher_down(&mut self) {
        let max = self.available_connections.len().saturating_sub(1);
        if self.connection_switcher_cursor < max {
            self.connection_switcher_cursor += 1;
        }
        self.disarm_connection_delete();
    }

    /// Confirm the highlighted connection — returns its URL if one exists.
    /// When a delete is armed for the current selection, this commits the
    /// delete instead and returns `None` (so the caller doesn't switch).
    pub fn confirm_connection_switch(&mut self) -> Option<String> {
        if self.connection_delete_armed.is_some() {
            // Treat Enter-while-armed as the second confirmation step.
            let _ = self.delete_selected_connection();
            return None;
        }
        let picked = self
            .available_connections
            .get(self.connection_switcher_cursor)
            .map(|c| (c.name.clone(), c.url.clone()));
        let url = picked.as_ref().map(|(_, u)| u.clone());
        if let Some((name, _)) = picked {
            // Bind the ACTIVE TAB (if any) to the chosen connection, then
            // activate by name so the switch also works before any tab
            // exists: warm (registered) connections swap channels
            // instantly; cold ones queue a reconnect.
            self.bind_active_tab_connection(&name);
            self.activate_connection_by_name(&name);
        }
        self.show_connection_switcher = false;
        self.disarm_connection_delete();
        url
    }

    /// Open the connection-error details popup. No-op when there's
    /// nothing to show.
    pub fn open_connect_error_popup(&mut self) -> bool {
        if self.schema_connect_error.is_some() {
            self.show_connect_error_popup = true;
            true
        } else {
            false
        }
    }

    pub fn close_connect_error_popup(&mut self) {
        self.show_connect_error_popup = false;
    }

    /// Re-trigger the handshake for the last failed connection.
    /// Called from the schema pane's `r` binding when the placeholder
    /// is showing a "Connection failed: …" error. Returns `true` when
    /// a retry was queued; `false` if there's nothing to retry (no
    /// stored target — e.g. the user has since switched connections).
    pub fn retry_connection(&mut self) -> bool {
        let Some(target) = self.schema_connect_target.clone() else {
            return false;
        };
        let name = target.label();
        self.schema_connect_error = None;
        self.schema_connect_error_kind = None;
        self.show_connect_error_popup = false;
        self.schema_connecting = true;
        self.pending_reconnect = Some(target);
        self.set_status(format!("Reconnecting to {name}…"));
        true
    }

    /// Bust the schema TTL cache and immediately re-fetch everything that was
    /// previously loaded in this session. Unlike `retry_connection` this does
    /// NOT re-open the DB pool — it only clears the timestamp fields so the
    /// existing lazy-load path re-fetches on the next tick.
    ///
    /// Returns `true` when a refresh was queued (active connection exists);
    /// `false` when there is nothing to refresh (no connection / no channel).
    /// Bind the active tab to the named connection. New queries from this
    /// tab run there; switching back to this tab re-activates it.
    pub fn bind_active_tab_connection(&mut self, name: &str) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.connection = Some(name.to_string());
        }
    }

    /// Make the active tab's bound connection the active one.
    ///
    /// - Unbound tab (or already active): no-op.
    /// - Bound + registered: swap the executor / schema-loader channels in
    ///   from [`AppState::connection_registry`], reset the schema sidebar to
    ///   the new connection, and regenerate the sqls config so the LSP
    ///   follows. No reconnect — the pool stays warm and in-flight queries
    ///   on the previous connection keep running.
    /// - Bound + NOT registered: fall back to the reconnect path
    ///   (`pending_reconnect`), which registers the connection when the
    ///   handshake lands.
    pub fn activate_tab_connection(&mut self) {
        let Some(name) = self
            .tabs
            .get(self.active_tab)
            .and_then(|t| t.connection.clone())
        else {
            return;
        };
        if self.active_connection.as_deref() == Some(name.as_str()) {
            return;
        }
        self.activate_connection_by_name(&name);
    }

    /// Activate the named connection: warm (registered) connections swap
    /// executor / schema-loader channels in from the registry with no
    /// reconnect; cold ones queue a handshake via `pending_reconnect`.
    pub fn activate_connection_by_name(&mut self, name: &str) {
        let conn = self.available_connections.iter().find(|c| c.name == name);
        let url = conn.map(|c| c.url.clone());
        let tls = conn.and_then(|c| c.tls.clone());
        if let Some(handles) = self.connection_registry.get(name).cloned() {
            self.stash_schema_snapshot();
            self.query_tx = Some(handles.query_tx);
            self.schema_load_tx = Some(handles.schema_load_tx);
            self.active_connection = Some(name.to_string());
            if let Some(ref u) = url {
                self.active_dialect = crate::highlight::Dialect::from_url(u);
                self.hand_to_sqls(u, tls.as_ref());
            }
            // The sidebar shows the previous connection's schema. Restore
            // this connection's stashed tree when we have one (instant,
            // TTL re-fetches stale subtrees); otherwise reset and reload
            // through the (warm) loader.
            self.schema_loads_inflight.clear();
            if let Some(snap) = self.schema_snapshots.remove(name) {
                self.schema_nodes = snap.nodes;
                self.schema_cursor = snap.cursor;
                self.databases_loaded_at = snap.databases_loaded_at;
                self.mark_schema_cache_dirty();
            } else {
                self.schema_nodes.clear();
                self.mark_schema_cache_dirty();
                self.databases_loaded_at = None;
                self.request_schema_load(SchemaLoadRequest::Databases);
            }
            self.set_status(format!("Connection: {name}"));
        } else if url.is_some() {
            // Never connected this session — full handshake via the
            // watcher loop, same as the switcher's cold path.
            self.stash_schema_snapshot();
            self.schema_connecting = true;
            self.schema_connect_error = None;
            self.schema_connect_error_kind = None;
            self.show_connect_error_popup = false;
            self.schema_nodes.clear();
            self.mark_schema_cache_dirty();
            self.pending_reconnect = Some(ConnectTarget::Saved(name.to_string()));
        } else {
            self.set_status(format!("Unknown connection: {name}"));
        }
    }

    /// Stash the current sidebar tree under the outgoing connection's name
    /// so switching back restores it instantly. No-op when no connection is
    /// active or the tree is empty (nothing worth restoring).
    fn stash_schema_snapshot(&mut self) {
        let Some(old) = self.active_connection.clone() else {
            return;
        };
        if self.schema_nodes.is_empty() {
            return;
        }
        let snapshot = SchemaSnapshot {
            nodes: std::mem::take(&mut self.schema_nodes),
            cursor: self.schema_cursor,
            databases_loaded_at: self.databases_loaded_at,
        };
        self.schema_snapshots.insert(old, snapshot);
    }

    pub fn refresh_schema(&mut self) -> bool {
        // No connection open yet → nothing to refresh.
        if self.active_connection.is_none() || self.schema_load_tx.is_none() {
            return false;
        }

        // Invalidate the root timestamp so the Databases list is refetched.
        self.databases_loaded_at = None;

        // Walk the tree: clear timestamps on nodes that were previously
        // fetched. We only bust already-loaded subtrees (same policy as
        // `refresh_stale_schema`) — don't preemptively load tables/columns
        // the user has never expanded.
        for node in self.schema_nodes.iter_mut() {
            if let SchemaNode::Database {
                tables_loaded_at,
                tables,
                ..
            } = node
            {
                if tables_loaded_at.is_some() {
                    *tables_loaded_at = None;
                }
                for t in tables.iter_mut() {
                    if let SchemaNode::Table {
                        columns_loaded_at, ..
                    } = t
                        && columns_loaded_at.is_some()
                    {
                        *columns_loaded_at = None;
                    }
                }
            }
        }

        // Now fire the load requests — the channel + inflight dedup logic
        // in `request_schema_load` handles the rest.
        self.request_schema_load(SchemaLoadRequest::Databases);
        let dbs: Vec<String> = self
            .schema_nodes
            .iter()
            .filter_map(|n| match n {
                SchemaNode::Database { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        for db in dbs {
            self.request_schema_load(SchemaLoadRequest::Tables { db });
        }
        true
    }

    pub fn open_add_connection(&mut self) {
        self.show_add_connection = true;
        self.add_connection_name.clear();
        self.add_connection_url.clear();
        self.add_connection_password.clear();
        self.add_connection_name_cursor = 0;
        self.add_connection_url_cursor = 0;
        self.add_connection_password_cursor = 0;
        self.add_connection_ca_cert.clear();
        self.add_connection_ca_cert_cursor = 0;
        self.add_connection_client_cert.clear();
        self.add_connection_client_cert_cursor = 0;
        self.add_connection_client_key.clear();
        self.add_connection_client_key_cursor = 0;
        self.add_connection_verify_mode = None;
        self.add_connection_field = AddConnectionField::Name;
        self.add_connection_error = None;
        self.edit_connection_original_name = None;
        self.disarm_connection_delete();
    }

    pub fn open_pgpass_picker(&mut self) {
        self.show_pgpass_picker = true;
        self.pgpass_picker_cursor = 0;
    }

    pub fn close_pgpass_picker(&mut self) {
        self.show_pgpass_picker = false;
    }

    pub fn pgpass_picker_down(&mut self) {
        let max = self.pgpass_entries.len().saturating_sub(1);
        self.pgpass_picker_cursor = (self.pgpass_picker_cursor + 1).min(max);
    }

    pub fn pgpass_picker_up(&mut self) {
        self.pgpass_picker_cursor = self.pgpass_picker_cursor.saturating_sub(1);
    }

    /// Apply the currently-selected pgpass entry to the add-connection form.
    ///
    /// The add-connection form is opened (cleared) first, then the fields are
    /// populated from the pgpass entry. Wildcards (`*`) are mapped to sensible
    /// defaults: `*` host → empty, `*` port → `5432`, `*` database → empty,
    /// `*` user → empty. The password is taken verbatim (wildcards here are
    /// kept as-is — a literal `*` password is unusual but the user can correct
    /// it). Closes the pgpass picker and opens the add-connection form.
    pub fn pgpass_apply_selected(&mut self) {
        let Some(entry) = self.pgpass_entries.get(self.pgpass_picker_cursor).cloned() else {
            return;
        };
        self.close_pgpass_picker();
        self.open_add_connection();

        let host = if entry.host == "*" {
            String::new()
        } else {
            entry.host.clone()
        };
        let port = if entry.port == "*" {
            "5432".to_string()
        } else {
            entry.port.clone()
        };
        let database = if entry.database == "*" {
            String::new()
        } else {
            entry.database.clone()
        };
        let user = if entry.user == "*" {
            String::new()
        } else {
            entry.user.clone()
        };

        // Build the URL using the `url` crate so user/db components that
        // contain special characters are percent-encoded correctly.
        let url = build_pgpass_url(&host, &port, &database, &user);
        let auto_name = build_pgpass_auto_name(&database, &host);

        self.add_connection_url = url;
        self.add_connection_url_cursor = self.add_connection_url.chars().count();
        self.add_connection_name = auto_name;
        self.add_connection_name_cursor = self.add_connection_name.chars().count();
        self.add_connection_password = entry.password.clone();
        self.add_connection_password_cursor = self.add_connection_password.chars().count();
    }

    pub fn open_edit_connection(&mut self) {
        let Some(conn) = self
            .available_connections
            .get(self.connection_switcher_cursor)
            .cloned()
        else {
            return;
        };
        self.show_add_connection = true;
        self.add_connection_name = conn.name.clone();
        // The URL row is shown as typed, so the password moves to the masked
        // Password field.
        let (url, password) = crate::config::split_url_password(&conn.url);
        self.add_connection_url = url;
        self.add_connection_password = password.unwrap_or_default();
        self.add_connection_name_cursor = self.add_connection_name.chars().count();
        self.add_connection_url_cursor = self.add_connection_url.chars().count();
        self.add_connection_password_cursor = self.add_connection_password.chars().count();
        // Populate TLS fields from the existing connection config. A table that
        // names no mode verifies in full.
        self.add_connection_verify_mode = conn
            .tls
            .as_ref()
            .map(|tls| tls.verify_mode.unwrap_or_default());
        if let Some(tls) = &conn.tls {
            self.add_connection_ca_cert = tls
                .ca_cert
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.add_connection_ca_cert_cursor = self.add_connection_ca_cert.chars().count();
            self.add_connection_client_cert = tls
                .client_cert
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.add_connection_client_cert_cursor =
                self.add_connection_client_cert.chars().count();
            self.add_connection_client_key = tls
                .client_key
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.add_connection_client_key_cursor = self.add_connection_client_key.chars().count();
        } else {
            self.add_connection_ca_cert.clear();
            self.add_connection_ca_cert_cursor = 0;
            self.add_connection_client_cert.clear();
            self.add_connection_client_cert_cursor = 0;
            self.add_connection_client_key.clear();
            self.add_connection_client_key_cursor = 0;
        }
        self.add_connection_field = AddConnectionField::Name;
        self.add_connection_error = None;
        self.edit_connection_original_name = Some(conn.name);
        self.disarm_connection_delete();
    }

    pub fn close_add_connection(&mut self) {
        self.show_add_connection = false;
        self.add_connection_error = None;
        self.edit_connection_original_name = None;
        self.add_connection_password.clear();
        self.add_connection_password_cursor = 0;
    }

    /// Drop any in-flight delete arming and clear its status hint.
    pub fn disarm_connection_delete(&mut self) {
        if self.connection_delete_armed.take().is_some() {
            self.clear_status();
        }
    }

    pub fn open_help(&mut self) {
        self.show_help = true;
        self.help_scroll = 0;
    }

    pub fn close_help(&mut self) {
        self.show_help = false;
        self.help_scroll = 0;
    }

    pub fn add_connection_tab(&mut self) {
        let tls_supported = url_supports_tls(&self.add_connection_url);
        self.add_connection_field = match self.add_connection_field {
            AddConnectionField::Name => AddConnectionField::Url,
            AddConnectionField::Url => AddConnectionField::Password,
            AddConnectionField::Password => {
                if tls_supported {
                    AddConnectionField::CaCert
                } else {
                    AddConnectionField::Name
                }
            }
            AddConnectionField::CaCert => AddConnectionField::ClientCert,
            AddConnectionField::ClientCert => AddConnectionField::ClientKey,
            AddConnectionField::ClientKey => AddConnectionField::VerifyMode,
            AddConnectionField::VerifyMode => AddConnectionField::Name,
        };
    }

    /// [`Self::add_connection_toggle_verify_mode`], the other way round.
    pub fn add_connection_toggle_verify_mode_back(&mut self) {
        // Two steps of three forward are one back.
        self.add_connection_toggle_verify_mode();
        self.add_connection_toggle_verify_mode();
    }

    /// Step the `VerifyMode` field through unset, `Full` and `Skip`.
    /// Only meaningful when `add_connection_field == VerifyMode`.
    pub fn add_connection_toggle_verify_mode(&mut self) {
        use sqeel_config::TlsVerifyMode;
        self.add_connection_verify_mode = match self.add_connection_verify_mode {
            None => Some(TlsVerifyMode::Full),
            Some(TlsVerifyMode::Full) => Some(TlsVerifyMode::Skip),
            Some(TlsVerifyMode::Skip) => None,
        };
    }

    fn add_connection_active(&mut self) -> (&mut String, &mut usize) {
        match self.add_connection_field {
            AddConnectionField::Name => (
                &mut self.add_connection_name,
                &mut self.add_connection_name_cursor,
            ),
            AddConnectionField::Url => (
                &mut self.add_connection_url,
                &mut self.add_connection_url_cursor,
            ),
            AddConnectionField::Password => (
                &mut self.add_connection_password,
                &mut self.add_connection_password_cursor,
            ),
            AddConnectionField::CaCert => (
                &mut self.add_connection_ca_cert,
                &mut self.add_connection_ca_cert_cursor,
            ),
            AddConnectionField::ClientCert => (
                &mut self.add_connection_client_cert,
                &mut self.add_connection_client_cert_cursor,
            ),
            AddConnectionField::ClientKey => (
                &mut self.add_connection_client_key,
                &mut self.add_connection_client_key_cursor,
            ),
            // VerifyMode is a toggle — fall back to the Name field so text
            // operations (type_char, backspace, etc.) are no-ops when the
            // toggle is focused. The TUI should route Space/Enter to
            // `add_connection_toggle_verify_mode` instead.
            AddConnectionField::VerifyMode => (
                &mut self.add_connection_name,
                &mut self.add_connection_name_cursor,
            ),
        }
    }

    pub fn add_connection_type_char(&mut self, ch: char) {
        self.add_connection_error = None;
        let (text, cur) = self.add_connection_active();
        let byte = text
            .char_indices()
            .nth(*cur)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        text.insert(byte, ch);
        *cur += 1;
    }

    pub fn add_connection_backspace(&mut self) {
        self.add_connection_error = None;
        let (text, cur) = self.add_connection_active();
        if *cur == 0 {
            return;
        }
        let end = text
            .char_indices()
            .nth(*cur)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        let start = text
            .char_indices()
            .nth(*cur - 1)
            .map(|(b, _)| b)
            .unwrap_or(0);
        text.replace_range(start..end, "");
        *cur -= 1;
    }

    pub fn add_connection_delete(&mut self) {
        self.add_connection_error = None;
        let (text, cur) = self.add_connection_active();
        let count = text.chars().count();
        if *cur >= count {
            return;
        }
        let start = text
            .char_indices()
            .nth(*cur)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        let end = text
            .char_indices()
            .nth(*cur + 1)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        text.replace_range(start..end, "");
    }

    pub fn add_connection_left(&mut self) {
        let (_, cur) = self.add_connection_active();
        *cur = cur.saturating_sub(1);
    }

    pub fn add_connection_right(&mut self) {
        let (text, cur) = self.add_connection_active();
        let count = text.chars().count();
        if *cur < count {
            *cur += 1;
        }
    }

    pub fn add_connection_home(&mut self) {
        let (_, cur) = self.add_connection_active();
        *cur = 0;
    }

    pub fn add_connection_end(&mut self) {
        let (text, cur) = self.add_connection_active();
        *cur = text.chars().count();
    }

    /// Build the `TlsConfig` from the current form state, or `None` when the
    /// URL scheme doesn't support TLS, or no path is filled in and no verify
    /// mode is chosen.
    fn build_tls_config(&self, url: &str) -> Option<sqeel_config::TlsConfig> {
        if !url_supports_tls(url) {
            return None;
        }
        let ca_cert = self.add_connection_ca_cert.trim();
        let client_cert = self.add_connection_client_cert.trim();
        let client_key = self.add_connection_client_key.trim();
        let verify_mode = self.add_connection_verify_mode;
        // Nothing asked for: the URL's parameters and the driver's defaults apply.
        if ca_cert.is_empty()
            && client_cert.is_empty()
            && client_key.is_empty()
            && verify_mode.is_none()
        {
            return None;
        }
        Some(sqeel_config::TlsConfig {
            ca_cert: if ca_cert.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(ca_cert))
            },
            client_cert: if client_cert.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(client_cert))
            },
            client_key: if client_key.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(client_key))
            },
            verify_mode: Some(verify_mode.unwrap_or_default()),
        })
    }

    /// Try to send a single query to the active executor. Returns false if not connected.
    pub fn send_query(&self, query: String, tab_idx: usize) -> bool {
        self.send_query_request(QueryRequest::Single(query, tab_idx))
    }

    /// Try to send a batch of queries to the active executor. Returns false if not connected.
    pub fn send_batch(&self, queries: Vec<String>, start_idx: usize) -> bool {
        self.send_query_request(QueryRequest::Batch(queries, start_idx))
    }

    fn send_query_request(&self, req: QueryRequest) -> bool {
        if let Some(tx) = &self.query_tx {
            tx.try_send(req).is_ok()
        } else {
            false
        }
    }

    /// Load the global scratch-query tabs from disk.
    /// Sets `tab_content_pending` so the TUI loads the first tab into the editor.
    pub fn load_tabs(&mut self) {
        let names = persistence::list_queries().unwrap_or_default();
        if names.is_empty() {
            match persistence::next_scratch_name() {
                Ok(name) => {
                    let _ = persistence::save_query(&name, "");
                    self.tabs = vec![TabEntry::open(name, String::new())];
                }
                Err(_) => {
                    self.tabs = vec![];
                    self.tab_content_pending = Some(String::new());
                    self.active_tab = 0;
                    return;
                }
            }
        } else {
            self.tabs = names.into_iter().map(TabEntry::new).collect();
        }
        self.active_tab = 0;
        if let Some(tab) = self.tabs.first_mut() {
            tab.last_accessed = Some(Instant::now());
            if let Some(content) = tab.content.clone() {
                // Seeded from disk via main() (scratch_xxx.sql already
                // loaded). Publish directly; no deferred read needed.
                self.tab_content_pending = Some(content);
            } else {
                // Defer the disk read so the TUI's spawn_blocking
                // handler runs it off the render loop. Show an empty
                // buffer immediately.
                let name = tab.name.clone();
                self.tab_content_pending = Some(String::new());
                self.pending_tab_load = Some(PendingTabLoad { tab_index: 0, name });
            }
        }
    }

    /// Switch to the tab at `idx`, saving current content first.
    /// Sets `tab_content_pending` for the TUI to drain.
    pub fn switch_to_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        // Persist current tab content in memory before leaving. Skip when the
        // TUI hasn't synced the live editor into `editor_content` yet —
        // otherwise we'd clobber the freshly loaded tab content with the
        // default empty buffer during startup restoration.
        if self.editor_content_synced
            && let Some(tab) = self.tabs.get_mut(self.active_tab)
        {
            tab.content = Some((*self.editor_content).clone());
        }
        self.active_tab = idx;
        self.activate_tab_connection();
        let (content, cursor, needs_load) = if let Some(tab) = self.tabs.get_mut(idx) {
            tab.last_accessed = Some(Instant::now());
            if let Some(ref c) = tab.content {
                (c.clone(), tab.cursor, None)
            } else {
                // Cold tab: show empty immediately so the editor isn't
                // stuck on the previous tab, and queue the disk read
                // for the TUI to run off the render loop.
                let load = PendingTabLoad {
                    tab_index: idx,
                    name: tab.name.clone(),
                };
                (String::new(), tab.cursor, Some(load))
            }
        } else {
            (String::new(), None, None)
        };
        self.tab_content_pending = Some(content);
        self.tab_cursor_pending = cursor;
        if let Some(load) = needs_load {
            self.pending_tab_load = Some(load);
        }
    }

    /// Called by the TUI when a deferred tab-content load completes.
    /// Stale results (the user switched elsewhere while the load ran)
    /// are still cached onto their tab but only published to the
    /// editor when `tab_index` matches the currently active tab.
    pub fn apply_loaded_tab_content(&mut self, tab_index: usize, content: String) {
        if let Some(tab) = self.tabs.get_mut(tab_index) {
            tab.content = Some(content.clone());
        }
        if tab_index == self.active_tab {
            self.tab_content_pending = Some(content);
            self.tab_cursor_pending = self.tabs.get(tab_index).and_then(|t| t.cursor);
        }
    }

    /// Snapshot of `(tab_name, row, col, connection)` for every tab with a
    /// known cursor or a connection binding. Used by the session writer.
    #[allow(clippy::type_complexity)]
    pub fn tab_cursor_snapshot(&self) -> Vec<(String, usize, usize, Option<String>)> {
        self.tabs
            .iter()
            .filter(|t| t.cursor.is_some() || t.connection.is_some())
            .map(|t| {
                let (r, c) = t.cursor.unwrap_or((0, 0));
                (t.name.clone(), r, c, t.connection.clone())
            })
            .collect()
    }

    /// Apply persisted cursors (from session.toml) onto matching tabs by name.
    /// Also seeds `tab_cursor_pending` for the active tab so the editor jumps
    /// to the saved position on startup.
    pub fn apply_tab_cursors(&mut self, cursors: &[(String, usize, usize, Option<String>)]) {
        for (name, r, c, conn) in cursors {
            if let Some(tab) = self.tabs.iter_mut().find(|t| &t.name == name) {
                tab.cursor = Some((*r, *c));
                tab.connection = conn.clone();
            }
        }
        if let Some(tab) = self.tabs.get(self.active_tab)
            && let Some(cur) = tab.cursor
        {
            self.tab_cursor_pending = Some(cur);
        }
    }

    pub fn next_tab(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let next = (self.active_tab + 1) % self.tabs.len();
        self.switch_to_tab(next);
    }

    pub fn prev_tab(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let prev = if self.active_tab == 0 {
            self.tabs.len() - 1
        } else {
            self.active_tab - 1
        };
        self.switch_to_tab(prev);
    }

    /// Open a new scratch file and switch to it.
    /// Rename the active tab's on-disk file and in-memory entry.
    /// `new_name` is sanitized and forced to end in `.sql`.
    pub fn rename_active_tab(&mut self, new_name: &str) -> anyhow::Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Name cannot be empty");
        }
        let stem = trimmed.strip_suffix(".sql").unwrap_or(trimmed);
        if !stem
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            anyhow::bail!("Name may only contain letters, digits, '-', '_', '.'");
        }
        let final_name = format!("{stem}.sql");
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            anyhow::bail!("No active tab");
        };
        if tab.name == final_name {
            return Ok(());
        }
        persistence::rename_query(&tab.name, &final_name)?;
        tab.name = final_name;
        Ok(())
    }

    /// Delete the active tab's on-disk file and drop the in-memory entry.
    /// If this was the last tab, a fresh empty scratch tab is created so the
    /// editor always has something to edit.
    pub fn delete_active_tab(&mut self) -> anyhow::Result<()> {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            anyhow::bail!("No active tab");
        };
        let name = tab.name.clone();
        persistence::delete_query(&name)?;
        self.tabs.remove(self.active_tab);
        if self.tabs.is_empty() {
            self.new_tab();
        } else {
            let new_idx = self.active_tab.min(self.tabs.len() - 1);
            self.active_tab = self.tabs.len(); // force switch_to_tab to reload
            self.switch_to_tab(new_idx);
        }
        Ok(())
    }

    pub fn new_tab(&mut self) {
        self.new_tab_with_content(String::new());
    }

    /// Create a fresh scratch tab pre-seeded with `content`. The scratch file
    /// on disk is written with the same content so `:w` is a no-op rather
    /// than a surprising overwrite. Used by the `<leader>h` history picker
    /// so the picked query lands in its own tab instead of clobbering the
    /// active buffer.
    pub fn new_tab_with_content(&mut self, content: String) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.content = Some((*self.editor_content).clone());
        }
        match persistence::next_scratch_name() {
            Ok(name) => {
                let _ = persistence::save_query(&name, &content);
                let mut tab = TabEntry::open(name, content.clone());
                tab.connection = self.active_connection.clone();
                self.tabs.push(tab);
                self.active_tab = self.tabs.len() - 1;
                self.tab_content_pending = Some(content);
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot create new scratch tab");
            }
        }
    }

    /// Evict content of cold tabs (not active, not accessed within 5 min) to free RAM.
    /// Dirty tabs are never evicted — their in-memory content is the only
    /// copy of unsaved edits (scratch files are only written by an explicit
    /// save), and `switch_to_tab` would cold-load from disk, losing them.
    pub fn evict_cold_tabs(&mut self) {
        let cutoff = std::time::Duration::from_secs(300);
        let now = Instant::now();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == self.active_tab || tab.dirty {
                continue;
            }
            if let Some(accessed) = tab.last_accessed
                && now.duration_since(accessed) > cutoff
            {
                tab.content = None;
            }
        }
    }

    /// Mark the active tab as having unsaved changes.  The live buffer
    /// lives in `editor_content`; we don't duplicate it into `tab.content`
    /// on every keystroke — `switch_to_tab` / `save_active_tab` pull from
    /// `editor_content` when the cached copy is actually needed.
    pub fn mark_active_dirty(&mut self) {
        if !self.editor_content_synced {
            return;
        }
        if self.tabs.is_empty() {
            let Ok(name) = persistence::next_scratch_name() else {
                return;
            };
            let mut entry = TabEntry::open(name, String::new());
            entry.content = None;
            entry.dirty = true;
            self.tabs.push(entry);
            self.active_tab = 0;
            return;
        }
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.last_accessed = Some(Instant::now());
            tab.dirty = true;
        }
    }

    /// Prepare a disk-write for the active tab. Updates the in-memory
    /// `tab.content` snapshot so it stays in sync with what we're
    /// about to write, but does NOT clear the tab's dirty flag — the
    /// caller calls [`mark_tab_saved`] once the disk write lands, so
    /// a failed write doesn't silently drop the user's unsaved state.
    ///
    /// Splits the sync disk I/O off from the state mutation so the
    /// TUI can ship [`PendingSave::commit`] to `spawn_blocking` and
    /// keep the render loop responsive during large saves.
    pub fn prepare_save_active_tab(&mut self) -> std::io::Result<PendingSave> {
        if self.tabs.is_empty() {
            let name = persistence::next_scratch_name()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let content: String = (*self.editor_content).clone();
            self.tabs
                .push(TabEntry::open(name.clone(), content.clone()));
            self.active_tab = 0;
            return Ok(PendingSave {
                name,
                content,
                tab_index: Some(0),
            });
        }
        let idx = self.active_tab;
        let tab = self
            .tabs
            .get_mut(idx)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no active tab"))?;
        let content: String = if self.editor_content_synced {
            (*self.editor_content).clone()
        } else {
            tab.content.clone().unwrap_or_default()
        };
        tab.content = Some(content.clone());
        tab.last_accessed = Some(Instant::now());
        let name = tab.name.clone();
        Ok(PendingSave {
            name,
            content,
            tab_index: Some(idx),
        })
    }

    /// Clear the dirty flag on the tab that [`prepare_save_active_tab`]
    /// or [`prepare_save_all_dirty`] scheduled for a write, now that
    /// the disk write has landed successfully.
    pub fn mark_tab_saved(&mut self, tab_index: usize) {
        if let Some(tab) = self.tabs.get_mut(tab_index) {
            tab.dirty = false;
        }
    }

    /// Prepare disk writes for every dirty tab. Mirrors
    /// [`prepare_save_active_tab`] but returns one [`PendingSave`] per
    /// dirty tab. Caller commits each write on a blocking task then
    /// calls [`mark_tab_saved`] for the successes.
    pub fn prepare_save_all_dirty(&mut self) -> Vec<PendingSave> {
        let mut out = Vec::new();
        let active = self.active_tab;
        let synced = self.editor_content_synced;
        let fresh_active_content: Option<String> = if synced {
            Some((*self.editor_content).clone())
        } else {
            None
        };
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if !tab.dirty {
                continue;
            }
            let content = if i == active {
                fresh_active_content
                    .as_ref()
                    .cloned()
                    .or_else(|| tab.content.clone())
            } else {
                tab.content.clone()
            };
            let Some(content) = content else {
                continue;
            };
            tab.content = Some(content.clone());
            out.push(PendingSave {
                name: tab.name.clone(),
                content,
                tab_index: Some(i),
            });
        }
        out
    }

    /// Synchronous convenience wrapper — prepares + commits + marks
    /// saved in one shot. Used by tests and any non-async caller; the
    /// TUI itself prefers the split form so the disk write can run on
    /// a blocking task.
    pub fn save_active_tab(&mut self) -> std::io::Result<String> {
        let pending = self.prepare_save_active_tab()?;
        pending.commit()?;
        if let Some(idx) = pending.tab_index {
            self.mark_tab_saved(idx);
        }
        Ok(pending.name)
    }

    /// Names of tabs with unsaved in-memory changes.
    pub fn dirty_tab_names(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|t| t.dirty)
            .map(|t| t.name.clone())
            .collect()
    }

    /// True if any open tab has unsaved changes.
    pub fn any_dirty(&self) -> bool {
        self.tabs.iter().any(|t| t.dirty)
    }

    /// Persist a successful query result to disk (errors are never stored).
    /// Returns the on-disk filename on success, so the caller can record it on
    /// the owning `ResultsTab` for session restoration.
    ///
    /// The result is filed under `conn_slug` — the connection the query ran
    /// on, supplied by the executor. It must NOT come from
    /// [`Self::active_connection`]: that can change while a query is in
    /// flight, which would save the result under the wrong connection's
    /// subdir and session restore would never find it.
    pub fn persist_result(
        &self,
        query: &str,
        result: &QueryResult,
        conn_slug: &str,
    ) -> Option<String> {
        let slug = persistence::sanitize_conn_slug(conn_slug);
        persistence::save_result(&slug, query, result).ok()
    }

    /// Record a query in history (dedup consecutive identical entries, max 100).
    ///
    /// `connection` is the connection the query RAN on, supplied by the
    /// executor. It must NOT come from [`Self::active_connection`]: that can
    /// change while a query is in flight, which would file the entry under
    /// the wrong connection (the same mid-flight-switch defect
    /// [`Self::persist_result`] guards against) and hide it from that
    /// connection's Ctrl-P/N recall.
    pub fn push_history(&mut self, query: &str, connection: Option<String>) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if self.query_history.last().map(|e| e.query.as_str()) != Some(&trimmed) {
            self.query_history.push(HistoryEntry {
                query: trimmed,
                timestamp: SystemTime::now(),
                connection,
            });
        }
        if self.query_history.len() > 100 {
            self.query_history.remove(0);
        }
        self.history_cursor = None;
    }

    /// Global indices of history entries belonging to the active
    /// connection (per-connection history: Ctrl-P/N and the picker only
    /// recall what ran HERE).
    fn history_indices(&self) -> Vec<usize> {
        self.query_history
            .iter()
            .enumerate()
            .filter(|(_, e)| e.connection == self.active_connection)
            .map(|(i, _)| i)
            .collect()
    }

    /// Move cursor back in the active connection's history and return
    /// that query, if available.
    pub fn history_prev(&mut self) -> Option<&str> {
        let indices = self.history_indices();
        if indices.is_empty() {
            return None;
        }
        // Position of the current cursor within the filtered view; a
        // cursor pointing at another connection's entry (stale after a
        // switch) restarts from the end.
        let pos = self
            .history_cursor
            .and_then(|c| indices.iter().position(|&i| i == c));
        let new_pos = match pos {
            None => indices.len() - 1,
            Some(0) => 0,
            Some(p) => p - 1,
        };
        let idx = indices[new_pos];
        self.history_cursor = Some(idx);
        self.query_history.get(idx).map(|e| e.query.as_str())
    }

    /// Move cursor forward in the active connection's history; returns
    /// None when past the end.
    pub fn history_next(&mut self) -> Option<&str> {
        let indices = self.history_indices();
        let pos = self
            .history_cursor
            .and_then(|c| indices.iter().position(|&i| i == c))?;
        let new_pos = pos + 1;
        if new_pos >= indices.len() {
            self.history_cursor = None;
            return None;
        }
        let idx = indices[new_pos];
        self.history_cursor = Some(idx);
        self.query_history.get(idx).map(|e| e.query.as_str())
    }
}

/// True when `url`'s userinfo carries a non-empty password segment
/// (`scheme://user:password@host/...`). Tells an edit that removes a password
/// from one that never saw it. Query-string passwords (`?password=foo`) aren't
/// detected: the keyring does not hold them.
fn url_has_plaintext_password(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    // Authority ends at the first `/`, `?`, or `#`. Anything past
    // those bytes isn't userinfo.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let Some((userinfo, _)) = authority.rsplit_once('@') else {
        return false;
    };
    let Some((_, password)) = userinfo.split_once(':') else {
        return false;
    };
    !password.is_empty()
}

/// Shape-check the user's connection URL before persisting. Catches
/// typos like `mysql:/host` or empty bodies (`mysql://`) at form-save
/// time so the failure surfaces inline instead of seconds later when
/// the async sqlx handshake errors. Stays intentionally shallow —
/// authoritative validation is sqlx's own connect call.
fn validate_connection_url(url: &str) -> Result<(), String> {
    const SCHEMES: &[&str] = &[
        "mysql",
        "mariadb",
        "postgres",
        "postgresql",
        "sqlite",
        "duckdb",
    ];
    let Some((scheme, rest)) = url.split_once(':') else {
        return Err("missing scheme (try `mysql://user@host/db`)".into());
    };
    if !SCHEMES.contains(&scheme) {
        return Err(format!(
            "unsupported scheme `{scheme}` — supported: {}",
            SCHEMES.join(", ")
        ));
    }
    // Network drivers want `scheme://...`; sqlite and duckdb also accept
    // single-colon forms (`sqlite::memory:`, `duckdb::memory:`, `duckdb:/path`)
    // so they skip the `//` requirement.
    if scheme != "sqlite" && scheme != "duckdb" && !rest.starts_with("//") {
        return Err(format!("expected `{scheme}://...`"));
    }
    let body = rest.trim_start_matches("//");
    if body.is_empty() || body == "/" {
        return Err("URL has no host or path".into());
    }
    Ok(())
}

/// Build a `postgres://user@host:port/database` URL from pgpass fields.
///
/// Uses the `url` crate so user and database components that contain
/// special characters are percent-encoded correctly. Empty host, user,
/// or database produce a partial URL the user can complete in the form.
fn build_pgpass_url(host: &str, port: &str, database: &str, user: &str) -> String {
    let host_part = if host.is_empty() { "localhost" } else { host };
    let port_num: u16 = port.parse().unwrap_or(5432);

    // Build via the url crate so set_username and set_path handle
    // percent-encoding of special characters in those components.
    let base = format!("postgres://{host_part}:{port_num}/");
    let Ok(mut parsed) = url::Url::parse(&base) else {
        return "postgres://".to_string();
    };
    if !user.is_empty() {
        let _ = parsed.set_username(user);
    }
    if !database.is_empty() {
        let db_path = format!("/{database}");
        parsed.set_path(&db_path);
    }
    parsed.to_string()
}

/// Auto-generate a human-readable connection name from database + host.
///
/// Examples: `mydb @ prod.example.com`, `* @ localhost`.
fn build_pgpass_auto_name(database: &str, host: &str) -> String {
    let db = if database.is_empty() { "*" } else { database };
    let h = if host.is_empty() { "localhost" } else { host };
    format!("{db} @ {h}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── per-tab connections ───────────────────────────────────────────────

    fn conn_cfg(name: &str, url: &str) -> crate::config::ConnectionConfig {
        toml::from_str::<crate::config::ConnectionConfig>(&format!("url = \"{url}\""))
            .map(|mut c| {
                c.name = name.to_string();
                c
            })
            .unwrap()
    }

    fn registry_handles() -> (
        ConnHandles,
        tokio::sync::mpsc::Receiver<QueryRequest>,
        tokio::sync::mpsc::Receiver<SchemaLoadRequest>,
    ) {
        let (qtx, qrx) = tokio::sync::mpsc::channel(4);
        let (ltx, lrx) = tokio::sync::mpsc::channel(4);
        (
            ConnHandles {
                query_tx: qtx,
                schema_load_tx: ltx,
                conn: None,
                tls_of: None,
            },
            qrx,
            lrx,
        )
    }

    #[test]
    fn evict_cold_tabs_skips_dirty_tabs() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let cold = Instant::now() - std::time::Duration::from_secs(301);
        let mut dirty_tab = TabEntry::open("dirty.sql".into(), "unsaved edits".into());
        dirty_tab.dirty = true;
        dirty_tab.last_accessed = Some(cold);
        let mut clean_tab = TabEntry::open("clean.sql".into(), "saved".into());
        clean_tab.last_accessed = Some(cold);
        s.tabs.push(dirty_tab);
        s.tabs.push(clean_tab);
        s.active_tab = 2; // neither tab is active

        s.evict_cold_tabs();

        assert_eq!(
            s.tabs[0].content.as_deref(),
            Some("unsaved edits"),
            "dirty tab must keep its in-memory content"
        );
        assert_eq!(s.tabs[1].content, None, "clean cold tab is evicted");
    }

    #[test]
    fn sqls_is_not_given_a_warm_connection_it_cannot_verify() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let mut verified = conn_cfg("verified", "mysql://u@h/db");
        verified.tls = Some(sqeel_config::TlsConfig {
            ca_cert: Some("ca.pem".into()),
            ..Default::default()
        });
        s.available_connections = vec![verified];
        let (handles, _queries, _loads) = registry_handles();
        s.connection_registry.insert("verified".into(), handles);

        s.activate_connection_by_name("verified");

        assert_eq!(s.pending_sqls_config, None);
        assert!(
            matches!(&s.pending_sqls_stop, Some(SqlsStop::Refused(why)) if why.contains("CA file")),
            "{:?}",
            s.pending_sqls_stop
        );
    }

    #[test]
    fn a_refusal_drops_the_sqls_restart_still_queued() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let ca = sqeel_config::TlsConfig {
            ca_cert: Some("ca.pem".into()),
            ..Default::default()
        };

        s.hand_to_sqls("mysql://localhost/db", None);
        let queued = s.pending_sqls_config.clone().expect("a config");
        assert_eq!(s.pending_sqls_stop, None);

        s.hand_to_sqls("mysql://u@h/db", Some(&ca));
        assert_eq!(s.pending_sqls_config, None);
        assert!(!queued.exists());
    }

    /// The file a later one replaces in the queue can hold a password.
    #[test]
    fn a_queued_sqls_config_is_deleted_when_it_is_replaced() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();

        s.hand_to_sqls("mysql://localhost/db", None);
        let first = s.pending_sqls_config.clone().expect("a config");
        s.hand_to_sqls("mysql://localhost/other", None);
        let second = s.pending_sqls_config.clone().expect("a config");

        assert_ne!(first, second);
        assert!(!first.exists());
        let _ = std::fs::remove_file(second);
    }

    #[test]
    fn the_verify_mode_steps_both_ways() {
        use sqeel_config::TlsVerifyMode;
        let state = AppState::new();
        let mut s = state.lock().unwrap();

        s.add_connection_toggle_verify_mode_back();
        assert_eq!(s.add_connection_verify_mode, Some(TlsVerifyMode::Skip));
        s.add_connection_toggle_verify_mode_back();
        assert_eq!(s.add_connection_verify_mode, Some(TlsVerifyMode::Full));
    }

    #[test]
    fn activate_tab_connection_swaps_registered_handles() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![
            conn_cfg("a", "sqlite:///tmp/a.db"),
            conn_cfg("b", "sqlite:///tmp/b.db"),
        ];
        let (handles_b, mut qrx_b, mut lrx_b) = registry_handles();
        s.connection_registry.insert("b".into(), handles_b);
        s.active_connection = Some("a".into());
        s.tabs.push(TabEntry::new("t1.sql".into()));
        s.tabs[0].connection = Some("b".into());
        s.active_tab = 0;

        s.activate_tab_connection();

        assert_eq!(s.active_connection.as_deref(), Some("b"));
        assert!(
            s.pending_reconnect.is_none(),
            "warm swap must not reconnect"
        );
        // The swapped-in query channel routes to b's executor.
        s.send_query("SELECT 1".into(), 0);
        assert!(qrx_b.try_recv().is_ok(), "query did not reach b's executor");
        // The schema reload request went to b's loader.
        assert!(matches!(lrx_b.try_recv(), Ok(SchemaLoadRequest::Databases)));
    }

    #[test]
    fn activate_tab_connection_cold_falls_back_to_reconnect() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![conn_cfg("cold", "sqlite:///tmp/cold.db")];
        s.active_connection = Some("warm".into());
        s.tabs.push(TabEntry::new("t1.sql".into()));
        s.tabs[0].connection = Some("cold".into());
        s.active_tab = 0;

        s.activate_tab_connection();

        assert_eq!(
            s.pending_reconnect,
            Some(ConnectTarget::Saved("cold".into()))
        );
        assert!(s.schema_connecting);
    }

    #[test]
    fn activate_tab_connection_unbound_or_same_is_noop() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.active_connection = Some("a".into());
        s.tabs.push(TabEntry::new("t1.sql".into()));
        s.active_tab = 0;
        s.activate_tab_connection();
        assert_eq!(s.active_connection.as_deref(), Some("a"));
        assert!(s.pending_reconnect.is_none());

        s.tabs[0].connection = Some("a".into());
        s.activate_tab_connection();
        assert!(s.pending_reconnect.is_none(), "same conn must be a no-op");
    }

    #[test]
    fn schema_snapshot_restores_on_warm_switch_back() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![
            conn_cfg("a", "sqlite:///tmp/a.db"),
            conn_cfg("b", "sqlite:///tmp/b.db"),
        ];
        let (handles_a, _qrx_a, mut lrx_a) = registry_handles();
        let (handles_b, _qrx_b, _lrx_b) = registry_handles();
        s.connection_registry.insert("a".into(), handles_a);
        s.connection_registry.insert("b".into(), handles_b);
        s.active_connection = Some("a".into());
        // a's sidebar has a loaded tree.
        s.schema_nodes = vec![SchemaNode::Database {
            name: "adb".into(),
            expanded: false,
            tables: vec![],
            tables_loaded_at: None,
        }];
        s.schema_cursor = 0;
        s.databases_loaded_at = Some(Instant::now());
        // a → b → a.
        s.activate_connection_by_name("b");
        assert!(s.schema_nodes.is_empty(), "b starts with an empty tree");
        s.activate_connection_by_name("a");
        assert_eq!(s.schema_nodes.len(), 1, "a's tree restored from snapshot");
        assert!(
            s.databases_loaded_at.is_some(),
            "restored TTL timestamp keeps the tree from an eager refetch"
        );
        // Snapshot restore must NOT fire a Databases reload for `a`.
        while let Ok(req) = lrx_a.try_recv() {
            assert!(
                !matches!(req, SchemaLoadRequest::Databases),
                "restored snapshot should not trigger a Databases refetch"
            );
        }
    }

    #[test]
    fn confirm_connection_switch_binds_active_tab() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![conn_cfg("prod", "sqlite:///tmp/p.db")];
        s.tabs.push(TabEntry::new("t1.sql".into()));
        s.active_tab = 0;
        s.open_connection_switcher();
        let url = s.confirm_connection_switch();
        assert_eq!(url.as_deref(), Some("sqlite:///tmp/p.db"));
        assert_eq!(s.tabs[0].connection.as_deref(), Some("prod"));
        // Cold connection → reconnect queued.
        assert_eq!(
            s.pending_reconnect,
            Some(ConnectTarget::Saved("prod".into()))
        );
    }

    #[test]
    fn tab_cursor_snapshot_carries_connection_binding() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.tabs.push(TabEntry::new("bound.sql".into()));
        s.tabs[0].connection = Some("prod".into());
        s.tabs.push(TabEntry::new("plain.sql".into()));
        s.tabs[1].cursor = Some((3, 7));

        let snap = s.tab_cursor_snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(
            snap[0],
            ("bound.sql".into(), 0, 0, Some("prod".to_string()))
        );
        assert_eq!(snap[1], ("plain.sql".into(), 3, 7, None));

        // Round-trip through apply.
        let state2 = AppState::new();
        let mut s2 = state2.lock().unwrap();
        s2.tabs.push(TabEntry::new("bound.sql".into()));
        s2.tabs.push(TabEntry::new("plain.sql".into()));
        s2.apply_tab_cursors(&snap);
        assert_eq!(s2.tabs[0].connection.as_deref(), Some("prod"));
        assert_eq!(s2.tabs[1].cursor, Some((3, 7)));
    }

    #[test]
    fn default_state() {
        let state = AppState::new();
        let s = state.lock().unwrap();
        assert_eq!(s.keybinding_mode, KeybindingMode::Vim);
        assert_eq!(s.vim_mode, VimMode::Normal);
        assert_eq!(s.focus, Focus::Editor);
        assert!(matches!(s.results(), ResultsPane::Empty));
        assert_eq!(s.editor_ratio, 1.0);
    }

    #[test]
    fn results_shrinks_editor() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["id".into()],
            rows: vec![vec![Some("1".into())]],
            col_widths: vec![],
            limited: false,
        });
        assert_eq!(s.editor_ratio, 0.5);
        assert!(matches!(s.results(), ResultsPane::Results(_)));
    }

    #[test]
    fn error_shrinks_editor() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_error("syntax error".into());
        assert_eq!(s.editor_ratio, 0.5);
        assert!(matches!(s.results(), ResultsPane::Error(_)));
    }

    #[test]
    fn scroll_results_bounds() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["id".into()],
            rows: vec![
                vec![Some("1".into())],
                vec![Some("2".into())],
                vec![Some("3".into())],
            ],
            col_widths: vec![],
            limited: false,
        });
        assert_eq!(s.results_scroll(), 0);
        s.scroll_results_down();
        assert_eq!(s.results_scroll(), 1);
        s.scroll_results_down();
        assert_eq!(s.results_scroll(), 2);
        // Cannot go past last row
        s.scroll_results_down();
        assert_eq!(s.results_scroll(), 2);
        s.scroll_results_up();
        assert_eq!(s.results_scroll(), 1);
    }

    #[test]
    fn results_visual_line_yank_tsv() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["a".into(), "b".into(), "c".into()],
            rows: vec![
                vec![Some("1".into()), Some("2".into()), Some("3".into())],
                vec![Some("4".into()), Some("5".into()), Some("6".into())],
                vec![Some("7".into()), Some("8".into()), Some("9".into())],
            ],
            col_widths: vec![],
            limited: false,
        });
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 1 };
        s.results_enter_selection(ResultsSelectionMode::Line);
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 1, col: 2 };
        let (text, label) = s.results_selection_yank().unwrap();
        assert_eq!(label, "Rows");
        assert_eq!(text, "1\t2\t3\n4\t5\t6");
    }

    #[test]
    fn results_visual_block_yank_rectangle() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["a".into(), "b".into(), "c".into()],
            rows: vec![
                vec![Some("1".into()), Some("2".into()), Some("3".into())],
                vec![Some("4".into()), Some("5".into()), Some("6".into())],
                vec![Some("7".into()), Some("8".into()), Some("9".into())],
            ],
            col_widths: vec![],
            limited: false,
        });
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 1 };
        s.results_enter_selection(ResultsSelectionMode::Block);
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 2, col: 2 };
        let (text, label) = s.results_selection_yank().unwrap();
        assert_eq!(label, "Block");
        assert_eq!(text, "2\t3\n5\t6\n8\t9");
    }

    #[test]
    fn results_selection_bounds_order() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["a".into(), "b".into(), "c".into()],
            rows: vec![
                vec![Some("1".into()), Some("2".into()), Some("3".into())],
                vec![Some("4".into()), Some("5".into()), Some("6".into())],
            ],
            col_widths: vec![],
            limited: false,
        });
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 1, col: 2 };
        s.results_enter_selection(ResultsSelectionMode::Block);
        // Move cursor back up-left.
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        let (top, bot, left, right) = s.results_selection_bounds().unwrap();
        assert_eq!((top, bot, left, right), (0, 1, 0, 2));
    }

    #[test]
    fn results_clear_selection() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["x".into()],
            rows: vec![vec![Some("1".into())]],
            col_widths: vec![],
            limited: false,
        });
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        s.results_enter_selection(ResultsSelectionMode::Line);
        assert!(s.result_tabs[0].selection.is_some());
        s.results_clear_selection();
        assert!(s.result_tabs[0].selection.is_none());
    }

    fn seeded_results() -> Arc<Mutex<AppState>> {
        let state = AppState::new();
        {
            let mut s = state.lock().unwrap();
            s.set_results(QueryResult {
                columns: vec!["a".into(), "b".into(), "c".into()],
                rows: (0..5)
                    .map(|i| {
                        vec![
                            Some(format!("{i}a")),
                            Some(format!("{i}b")),
                            Some(format!("{i}c")),
                        ]
                    })
                    .collect(),
                col_widths: vec![],
                limited: false,
            });
        }
        state
    }

    #[test]
    fn results_cursor_first_and_last_row_from_cell() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 2, col: 1 };
        s.results_cursor_first_row();
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 0, col: 1 }
        );
        s.results_cursor_last_row();
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 4, col: 1 }
        );
    }

    #[test]
    fn results_row_start_and_end_clamp_to_columns() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 2, col: 1 };
        s.results_cursor_row_start();
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 2, col: 0 }
        );
        s.results_cursor_row_end();
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 2, col: 2 }
        );
    }

    #[test]
    fn results_find_forward_jumps_to_first_match() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        assert!(s.results_find("2b", true, false));
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 2, col: 1 }
        );
    }

    #[test]
    fn results_find_skip_current_walks_past_active_match() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        // "a" appears in every row, col 0. Seed cursor on a match and
        // confirm skip_current advances to the next one.
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 1, col: 0 };
        assert!(s.results_find("a", true, true));
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 2, col: 0 }
        );
    }

    #[test]
    fn results_find_backward_wraps_around() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        // Backward from (0,0) should wrap to the last match in the grid.
        assert!(s.results_find("4c", false, false));
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 4, col: 2 }
        );
    }

    #[test]
    fn results_find_is_case_insensitive() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_results(QueryResult {
            columns: vec!["x".into()],
            rows: vec![vec![Some("Alpha".into())], vec![Some("beta".into())]],
            col_widths: vec![],
            limited: false,
        });
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        assert!(s.results_find("BETA", true, true));
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 1, col: 0 }
        );
    }

    #[test]
    fn parse_hover_table_picks_up_pipe_grid() {
        let text = "\
description preamble

| name | type |
| ---- | ---- |
| id   | int  |
| name | text |

trailing prose ignored";
        let t = AppState::parse_hover_table(text).expect("table parsed");
        assert_eq!(t.columns, vec!["name", "type"]);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0], vec![Some("id".into()), Some("int".into())]);
        assert_eq!(t.rows[1], vec![Some("name".into()), Some("text".into())]);
    }

    #[test]
    fn parse_hover_table_strips_inline_backticks() {
        let text = "| name | type |\n| ---- | ---- |\n| `id` | `int` |\n| **pk** | _bool_ |";
        let t = AppState::parse_hover_table(text).expect("table parsed");
        assert_eq!(t.rows[0], vec![Some("id".into()), Some("int".into())]);
        assert_eq!(t.rows[1], vec![Some("pk".into()), Some("bool".into())]);
    }

    #[test]
    fn parse_hover_table_none_for_plain_text() {
        assert!(AppState::parse_hover_table("just words").is_none());
        assert!(AppState::parse_hover_table("| only | header |").is_none());
    }

    #[test]
    fn open_hover_table_shifts_focus() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.focus = Focus::Editor;
        let t = QueryResult {
            columns: vec!["a".into()],
            rows: vec![vec![Some("x".into())]],
            col_widths: vec![3],
            limited: false,
        };
        s.open_hover_table(t);
        assert_eq!(s.focus, Focus::Hover);
        assert_eq!(s.hover_prev_focus, Some(Focus::Editor));
        assert!(s.hover_table.is_some());
    }

    #[test]
    fn close_hover_restores_focus() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.focus = Focus::Editor;
        let t = QueryResult {
            columns: vec!["a".into()],
            rows: vec![vec![Some("x".into())]],
            col_widths: vec![3],
            limited: false,
        };
        s.open_hover_table(t);
        s.close_hover();
        assert_eq!(s.focus, Focus::Editor);
        assert!(s.hover_table.is_none());
    }

    #[test]
    fn hover_cursor_move_clamps_to_grid() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let t = QueryResult {
            columns: vec!["a".into(), "b".into()],
            rows: vec![
                vec![Some("1".into()), Some("2".into())],
                vec![Some("3".into()), Some("4".into())],
            ],
            col_widths: vec![3, 3],
            limited: false,
        };
        s.open_hover_table(t);
        s.hover_cursor_move(10, 10);
        assert_eq!(s.hover_cursor, ResultsCursor::Cell { row: 1, col: 1 });
        s.hover_cursor_move(-10, -10);
        assert_eq!(s.hover_cursor, ResultsCursor::Cell { row: 0, col: 0 });
    }

    #[test]
    fn hover_yank_cell_returns_value_under_cursor() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let t = QueryResult {
            columns: vec!["a".into(), "b".into()],
            rows: vec![vec![Some("x".into()), Some("y".into())]],
            col_widths: vec![3, 3],
            limited: false,
        };
        s.open_hover_table(t);
        s.hover_cursor_move(0, 1);
        let (text, label) = s.hover_yank().unwrap();
        assert_eq!(label, "Cell");
        assert_eq!(text, "y");
    }

    #[test]
    fn results_find_no_match_returns_false() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Cell { row: 0, col: 0 };
        assert!(!s.results_find("zzz", true, false));
        // Cursor unchanged on miss.
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 0, col: 0 }
        );
    }

    #[test]
    fn results_first_row_from_header_lands_on_body() {
        let state = seeded_results();
        let mut s = state.lock().unwrap();
        s.result_tabs[0].cursor = ResultsCursor::Header(2);
        s.results_cursor_first_row();
        assert_eq!(
            s.result_tabs[0].cursor,
            ResultsCursor::Cell { row: 0, col: 2 }
        );
    }

    #[test]
    fn scroll_schema_viewport_moves_offset() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        // Populate a deep-enough tree that there's something to scroll.
        s.set_schema_nodes(
            (0..20)
                .map(|i| SchemaNode::Database {
                    name: format!("db{i}"),
                    expanded: false,
                    tables: vec![],
                    tables_loaded_at: None,
                })
                .collect(),
        );
        s.schema_viewport_rows.store(5, Ordering::Relaxed);
        assert_eq!(s.schema_scroll_offset, 0);
        s.scroll_schema_viewport(3);
        assert_eq!(s.schema_scroll_offset, 3);
        s.scroll_schema_viewport(-1);
        assert_eq!(s.schema_scroll_offset, 2);
        // Clamped to max_offset = 20 - 5 = 15.
        s.scroll_schema_viewport(100);
        assert_eq!(s.schema_scroll_offset, 15);
    }

    #[test]
    fn dismiss_restores_editor() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_error("oops".into());
        s.dismiss_results();
        assert_eq!(s.editor_ratio, 1.0);
        assert!(matches!(s.results(), ResultsPane::Empty));
    }

    #[test]
    fn history_push_and_recall() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.push_history("SELECT 1", None);
        s.push_history("SELECT 2", None);
        s.push_history("SELECT 3", None);
        assert_eq!(s.query_history.len(), 3);
        // Each entry has a query string and a timestamp.
        assert!(s.query_history.iter().all(|e| !e.query.is_empty()));
        assert_eq!(s.history_prev(), Some("SELECT 3"));
        assert_eq!(s.history_prev(), Some("SELECT 2"));
        assert_eq!(s.history_prev(), Some("SELECT 1"));
        // At start — stays at first
        assert_eq!(s.history_prev(), Some("SELECT 1"));
        assert_eq!(s.history_next(), Some("SELECT 2"));
        assert_eq!(s.history_next(), Some("SELECT 3"));
        // Past end
        assert_eq!(s.history_next(), None);
        assert_eq!(s.history_cursor, None);
    }

    #[test]
    fn history_deduplicates_consecutive() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.push_history("SELECT 1", None);
        s.push_history("SELECT 1", None);
        s.push_history("SELECT 1", None);
        assert_eq!(s.query_history.len(), 1);
    }

    #[test]
    fn history_is_scoped_per_connection() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.active_connection = Some("a".into());
        s.push_history("SELECT a1", Some("a".into()));
        s.push_history("SELECT a2", Some("a".into()));
        s.active_connection = Some("b".into());
        s.push_history("SELECT b1", Some("b".into()));

        // Recall under b only sees b's entries.
        assert_eq!(s.history_prev(), Some("SELECT b1"));
        assert_eq!(s.history_prev(), Some("SELECT b1"), "clamped at oldest");
        assert_eq!(s.history_next(), None);

        // Switch to a: cursor pointing at b's entry restarts from a's end.
        s.active_connection = Some("a".into());
        assert_eq!(s.history_prev(), Some("SELECT a2"));
        assert_eq!(s.history_prev(), Some("SELECT a1"));

        // No connection → only entries pushed with no connection.
        s.active_connection = None;
        assert_eq!(s.history_prev(), None);
    }

    #[test]
    fn history_stamps_connection_that_ran_not_active() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        // A query run on "a" that finishes after a switch to "b" must be
        // recorded under "a" — the executor threads its own connection name
        // in, mirroring persist_result. The old code stamped the *active*
        // connection, so the entry vanished from a's per-connection recall.
        s.active_connection = Some("b".into());
        s.push_history("SELECT slow", Some("a".into()));
        s.active_connection = Some("a".into());
        assert_eq!(s.history_prev(), Some("SELECT slow"));
        s.active_connection = Some("b".into());
        assert_eq!(s.history_prev(), None);
    }

    #[test]
    fn history_max_100() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        for i in 0..110 {
            s.push_history(&format!("SELECT {i}"), None);
        }
        assert_eq!(s.query_history.len(), 100);
        // Oldest entries evicted; last entry is SELECT 109.
        assert_eq!(
            s.query_history.last().map(|e| e.query.as_str()),
            Some("SELECT 109")
        );
    }

    fn sample_schema() -> Vec<SchemaNode> {
        vec![
            SchemaNode::Database {
                name: "deepci_maindb".into(),
                expanded: false,
                tables_loaded_at: Some(std::time::Instant::now()),
                tables: vec![
                    SchemaNode::Table {
                        name: "users".into(),
                        expanded: false,
                        columns_loaded_at: Some(std::time::Instant::now()),
                        columns: vec![
                            SchemaNode::Column {
                                name: "id".into(),
                                type_name: "INT".into(),
                                nullable: false,
                                is_pk: true,
                            },
                            SchemaNode::Column {
                                name: "email".into(),
                                type_name: "TEXT".into(),
                                nullable: false,
                                is_pk: false,
                            },
                        ],
                        indexes: vec![],
                        foreign_keys: vec![],
                        relations_loaded_at: None,
                        indexes_expanded: false,
                        foreign_keys_expanded: false,
                    },
                    SchemaNode::Table {
                        name: "orders".into(),
                        expanded: false,
                        columns_loaded_at: None,
                        columns: vec![],
                        indexes: vec![],
                        foreign_keys: vec![],
                        relations_loaded_at: None,
                        indexes_expanded: false,
                        foreign_keys_expanded: false,
                    },
                ],
            },
            SchemaNode::Database {
                name: "analytics".into(),
                expanded: false,
                tables_loaded_at: None,
                tables: vec![],
            },
        ]
    }

    #[test]
    fn hover_table_index_resolves_after_rebuild() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());

        // First match in schema order, case-insensitive, columns loaded.
        let expected = Some(("deepci_maindb".to_string(), true));
        assert_eq!(s.find_table("users"), expected);
        assert_eq!(s.find_table("USERS"), expected);

        // `users` has columns_loaded_at set — hover renders a grid from the
        // index with the ✓/"" PK and nullable markers.
        let hover = s.hover_table_from_cache("users").unwrap();
        assert_eq!(hover.columns, vec!["Column", "Type", "PK", "Nullable"]);
        let cells: Vec<Vec<String>> = hover
            .rows
            .iter()
            .map(|r| r.iter().map(|c| c.clone().unwrap()).collect())
            .collect();
        assert_eq!(
            cells,
            vec![
                vec!["id".into(), "INT".into(), "✓".into(), String::new()],
                vec!["email".into(), "TEXT".into(), String::new(), String::new()],
            ]
        );

        // `orders` matches but its columns aren't loaded — the whole call
        // returns None (the original early return), not a later scan.
        assert_eq!(s.hover_table_from_cache("orders"), None);

        // First-wins: a later table whose lowercase name collides (here in
        // the `analytics` db, with no columns loaded) must not shadow the
        // first match — the hover would be None if it did.
        s.set_db_tables("analytics", &["Users".into()]);
        s.rebuild_schema_cache_if_dirty();
        assert_eq!(s.find_table("users"), expected);
        assert_eq!(s.hover_table_from_cache("Users").unwrap().rows.len(), 2);

        // Rebuild refresh: a table added after the initial rebuild resolves.
        s.set_db_tables(
            "deepci_maindb",
            &["users".into(), "orders".into(), "brand_new".into()],
        );
        s.rebuild_schema_cache_if_dirty();
        assert_eq!(
            s.find_table("brand_new"),
            Some(("deepci_maindb".to_string(), false))
        );
    }

    #[test]
    fn completions_qualified_by_database() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Qualified {
            parent: "deepci_maindb".into(),
        };
        let (items, _) = s.completions_for_context(&ctx, "");
        assert_eq!(
            items.as_slice(),
            &["orders".to_string(), "users".to_string()]
        );
    }

    #[test]
    fn completions_qualified_by_database_case_insensitive() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Qualified {
            parent: "DEEPCI_MAINDB".into(),
        };
        let (items, _) = s.completions_for_context(&ctx, "use");
        assert_eq!(items.as_slice(), &["users".to_string()]);
    }

    #[test]
    fn completions_qualified_by_table() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Qualified {
            parent: "users".into(),
        };
        let (items, _) = s.completions_for_context(&ctx, "");
        assert_eq!(items.as_slice(), &["email".to_string(), "id".to_string()]);
    }

    #[test]
    fn completions_table_context_lists_all_tables() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Table;
        let (items, _) = s.completions_for_context(&ctx, "");
        assert_eq!(
            items.as_slice(),
            &["orders".to_string(), "users".to_string()]
        );
    }

    #[test]
    fn completions_column_context_scopes_to_tables() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Column {
            tables: vec!["users".into()],
        };
        let (items, _) = s.completions_for_context(&ctx, "");
        assert_eq!(items.as_slice(), &["email".to_string(), "id".to_string()]);
    }

    #[test]
    fn completions_column_context_empty_tables_returns_all_columns() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Column { tables: vec![] };
        let (items, _) = s.completions_for_context(&ctx, "");
        assert_eq!(items.as_slice(), &["email".to_string(), "id".to_string()]);
    }

    #[test]
    fn completions_any_context_returns_everything() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Any;
        let (items, _) = s.completions_for_context(&ctx, "");
        // Databases, tables, and columns — all deduped + sorted.
        assert!(items.contains(&"deepci_maindb".to_string()));
        assert!(items.contains(&"analytics".to_string()));
        assert!(items.contains(&"users".to_string()));
        assert!(items.contains(&"email".to_string()));
    }

    #[test]
    fn completions_prefix_filter_case_insensitive() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Table;
        let (items, _) = s.completions_for_context(&ctx, "OR");
        assert_eq!(items.as_slice(), &["orders".to_string()]);
    }

    #[test]
    fn completion_pool_refreshes_after_schema_mutation() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        let ctx = CompletionCtx::Table;
        let (pool1, _) = s.completions_for_context(&ctx, "");

        // Mutate WITHOUT a full rebuild: marks the cache dirty → bumps
        // `schema_gen`, so a memo keyed on it must come up stale.
        s.set_db_tables(
            "deepci_maindb",
            &["users".into(), "orders".into(), "brand_new".into()],
        );

        let (pool2, _) = s.completions_for_context(&ctx, "");
        // A stale memo would miss the fresh table.
        assert!(pool2.as_slice().contains(&"brand_new".to_string()));
        assert_ne!(pool2.as_slice(), pool1.as_slice());

        // A different ctx is respected: Any returns the identifier cache
        // (which `set_db_tables` hasn't rebuilt), not the Table memo.
        let (any_pool, _) = s.completions_for_context(&CompletionCtx::Any, "");
        assert!(!any_pool.as_slice().contains(&"brand_new".to_string()));
        assert_ne!(any_pool.as_slice(), pool2.as_slice());

        // Repeat with no mutation → memo hit: the exact same Arc.
        let (pool3, _) = s.completions_for_context(&ctx, "");
        assert!(Arc::ptr_eq(&pool2, &pool3));
    }

    #[test]
    fn lazy_load_fires_tables_for_unloaded_database() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        s.schema_load_tx = Some(tx);

        let ctx = CompletionCtx::Qualified {
            parent: "analytics".into(),
        };
        s.lazy_load_for_context(&ctx);

        let req = rx.try_recv().expect("expected Tables request");
        assert_eq!(
            req,
            SchemaLoadRequest::Tables {
                db: "analytics".into()
            }
        );
    }

    #[test]
    fn lazy_load_skips_loaded_database() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        s.schema_load_tx = Some(tx);

        let ctx = CompletionCtx::Qualified {
            parent: "deepci_maindb".into(),
        };
        s.lazy_load_for_context(&ctx);

        assert!(rx.try_recv().is_err(), "should not load already-loaded db");
    }

    #[test]
    fn lazy_load_fires_columns_for_unloaded_table() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        s.schema_load_tx = Some(tx);

        let ctx = CompletionCtx::Qualified {
            parent: "orders".into(),
        };
        s.lazy_load_for_context(&ctx);

        let req = rx.try_recv().expect("expected Columns request");
        assert_eq!(
            req,
            SchemaLoadRequest::Columns {
                db: "deepci_maindb".into(),
                table: "orders".into()
            }
        );
    }

    #[test]
    fn lazy_load_column_ctx_fires_for_referenced_tables() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(sample_schema());
        s.schema_load_tx = Some(tx);

        let ctx = CompletionCtx::Column {
            tables: vec!["orders".into(), "users".into()],
        };
        s.lazy_load_for_context(&ctx);

        // Only `orders` is unloaded — users already has columns.
        let req = rx.try_recv().expect("expected Columns request");
        assert_eq!(
            req,
            SchemaLoadRequest::Columns {
                db: "deepci_maindb".into(),
                table: "orders".into()
            }
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn request_schema_load_dedupes_inflight() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);

        let req = SchemaLoadRequest::Tables { db: "foo".into() };
        s.request_schema_load(req.clone());
        s.request_schema_load(req.clone());
        s.request_schema_load(req.clone());

        assert!(rx.try_recv().is_ok());
        assert!(
            rx.try_recv().is_err(),
            "in-flight duplicates must be suppressed"
        );
        assert_eq!(s.schema_pending_loads, 1);

        // After the loader finishes, the same request is eligible again.
        s.finish_schema_load(&req);
        assert_eq!(s.schema_pending_loads, 0);
        s.request_schema_load(req);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn refresh_stale_schema_skips_fresh_entries() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_ttl = std::time::Duration::from_secs(300);
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema()); // stamps databases_loaded_at = now
        // Drain the dedup set so nothing is falsely blocked.
        s.schema_loads_inflight.clear();
        s.schema_pending_loads = 0;

        s.refresh_stale_schema();
        assert!(
            rx.try_recv().is_err(),
            "fresh caches must not trigger refreshes"
        );
    }

    #[test]
    fn refresh_stale_schema_refetches_expired_tables() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_ttl = std::time::Duration::from_millis(1);
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema());
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.schema_loads_inflight.clear();
        s.schema_pending_loads = 0;

        s.refresh_stale_schema();

        let mut got = Vec::new();
        while let Ok(req) = rx.try_recv() {
            got.push(req);
        }
        // Expect at least a Databases refresh plus Tables for deepci_maindb.
        assert!(got.contains(&SchemaLoadRequest::Databases));
        assert!(got.contains(&SchemaLoadRequest::Tables {
            db: "deepci_maindb".into()
        }));
        // `users` had columns_loaded_at set — it should refetch. `orders`
        // never loaded columns, so we must NOT preemptively fetch them.
        assert!(got.contains(&SchemaLoadRequest::Columns {
            db: "deepci_maindb".into(),
            table: "users".into()
        }));
        assert!(!got.contains(&SchemaLoadRequest::Columns {
            db: "deepci_maindb".into(),
            table: "orders".into()
        }));
    }

    #[test]
    fn refresh_stale_schema_noop_when_ttl_is_zero() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_ttl = std::time::Duration::ZERO;
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema());

        s.refresh_stale_schema();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn refresh_schema_returns_false_without_connection() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        // active_connection is None by default → no-op.
        assert!(!s.refresh_schema());
    }

    #[test]
    fn refresh_schema_busts_timestamps_and_fires_requests() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.active_connection = Some("test_conn".into());
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema());
        s.schema_loads_inflight.clear();
        s.schema_pending_loads = 0;

        let triggered = s.refresh_schema();
        assert!(triggered, "should return true when connection is active");

        // databases_loaded_at must have been cleared (None).
        assert!(
            s.databases_loaded_at.is_none(),
            "databases_loaded_at must be None after refresh_schema"
        );

        // tables_loaded_at on deepci_maindb was Some → must now be None.
        let db_node = s
            .schema_nodes
            .iter()
            .find(|n| n.name() == "deepci_maindb")
            .unwrap();
        if let SchemaNode::Database {
            tables_loaded_at, ..
        } = db_node
        {
            assert!(
                tables_loaded_at.is_none(),
                "tables_loaded_at must be cleared"
            );
        } else {
            panic!("expected Database node");
        }

        // Channel must have received at least a Databases request.
        let mut got = Vec::new();
        while let Ok(req) = rx.try_recv() {
            got.push(req);
        }
        assert!(
            got.contains(&SchemaLoadRequest::Databases),
            "must fire Databases request"
        );
        assert!(
            got.contains(&SchemaLoadRequest::Tables {
                db: "deepci_maindb".into()
            }),
            "must fire Tables request for deepci_maindb"
        );
    }

    #[test]
    fn invalidate_for_ddl_databases_fires_databases_load() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);

        s.invalidate_for_ddl(&DdlEffect::Databases);
        assert_eq!(rx.try_recv().unwrap(), SchemaLoadRequest::Databases);
    }

    #[test]
    fn invalidate_for_ddl_tables_qualified() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);

        s.invalidate_for_ddl(&DdlEffect::Tables {
            db: Some("deepci_maindb".into()),
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            SchemaLoadRequest::Tables {
                db: "deepci_maindb".into()
            }
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn invalidate_for_ddl_tables_unqualified_fans_out() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema());

        s.invalidate_for_ddl(&DdlEffect::Tables { db: None });

        let mut got = Vec::new();
        while let Ok(req) = rx.try_recv() {
            got.push(req);
        }
        // Databases reload, plus Tables for every db with a loaded cache.
        // `analytics` has tables_loaded_at=None so it must NOT be fetched.
        assert!(got.contains(&SchemaLoadRequest::Databases));
        assert!(got.contains(&SchemaLoadRequest::Tables {
            db: "deepci_maindb".into()
        }));
        assert!(!got.contains(&SchemaLoadRequest::Tables {
            db: "analytics".into()
        }));
    }

    #[test]
    fn invalidate_for_ddl_columns_qualified() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);

        s.invalidate_for_ddl(&DdlEffect::Columns {
            db: Some("mydb".into()),
            table: "users".into(),
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            SchemaLoadRequest::Columns {
                db: "mydb".into(),
                table: "users".into()
            }
        );
    }

    #[test]
    fn invalidate_for_ddl_columns_unqualified_fans_across_dbs() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_load_tx = Some(tx);
        // Two databases, both containing a `users` table.
        s.set_schema_nodes(vec![
            SchemaNode::Database {
                name: "db1".into(),
                expanded: false,
                tables_loaded_at: Some(Instant::now()),
                tables: vec![SchemaNode::Table {
                    name: "users".into(),
                    expanded: false,
                    columns_loaded_at: None,
                    columns: vec![],
                    indexes: vec![],
                    foreign_keys: vec![],
                    relations_loaded_at: None,
                    indexes_expanded: false,
                    foreign_keys_expanded: false,
                }],
            },
            SchemaNode::Database {
                name: "db2".into(),
                expanded: false,
                tables_loaded_at: Some(Instant::now()),
                tables: vec![SchemaNode::Table {
                    name: "users".into(),
                    expanded: false,
                    columns_loaded_at: None,
                    columns: vec![],
                    indexes: vec![],
                    foreign_keys: vec![],
                    relations_loaded_at: None,
                    indexes_expanded: false,
                    foreign_keys_expanded: false,
                }],
            },
        ]);

        s.invalidate_for_ddl(&DdlEffect::Columns {
            db: None,
            table: "users".into(),
        });

        let mut got = Vec::new();
        while let Ok(req) = rx.try_recv() {
            got.push(req);
        }
        assert!(got.contains(&SchemaLoadRequest::Columns {
            db: "db1".into(),
            table: "users".into()
        }));
        assert!(got.contains(&SchemaLoadRequest::Columns {
            db: "db2".into(),
            table: "users".into()
        }));
    }

    #[test]
    fn lazy_load_for_context_honors_ttl() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<SchemaLoadRequest>(64);
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_ttl = std::time::Duration::from_millis(1);
        s.schema_load_tx = Some(tx);
        s.set_schema_nodes(sample_schema());
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.schema_loads_inflight.clear();
        s.schema_pending_loads = 0;

        // `deepci_maindb` is loaded but stale → must re-fire Tables.
        let ctx = CompletionCtx::Qualified {
            parent: "deepci_maindb".into(),
        };
        s.lazy_load_for_context(&ctx);
        let req = rx.try_recv().expect("expected stale Tables refresh");
        assert_eq!(
            req,
            SchemaLoadRequest::Tables {
                db: "deepci_maindb".into()
            }
        );
    }

    /// Regression: above the heavy-pipeline gate (buffers > 2 MB) the
    /// TUI used to leave `editor_content_synced = false`, so a `:w`
    /// would write the stale cached `tab.content` instead of the
    /// freshly updated `editor_content`. Pins the underlying
    /// `save_active_tab` contract — the TUI is expected to flip
    /// `editor_content_synced = true` before invoking save.
    #[test]
    fn save_active_tab_uses_editor_content_when_synced() {
        use std::sync::Arc;
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.tabs.push(TabEntry::open(
            "scratch_sync".into(),
            "stale on disk".to_string(),
        ));
        s.active_tab = 0;
        s.editor_content = Arc::new("fresh edit".to_string());
        s.editor_content_synced = true;
        let _ = s.save_active_tab();
        assert_eq!(s.tabs[0].content.as_deref(), Some("fresh edit"));
    }

    #[test]
    fn persist_result_filed_under_query_connection_not_active() {
        let (_guard, data) = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        // The user switched connections while the query was in flight.
        s.active_connection = Some("switched_mid_query".into());
        let result = QueryResult {
            columns: vec!["col".into()],
            rows: vec![vec![Some("val".into())]],
            col_widths: vec![],
            limited: false,
        };
        let filename = s
            .persist_result("SELECT 1", &result, "ran_on_conn")
            .expect("persist should succeed");
        let results = data.join("results");
        assert!(
            results.join("ran_on_conn").join(&filename).exists(),
            "result must be filed under the connection it ran on"
        );
        assert!(
            !results.join("switched_mid_query").exists(),
            "active_connection must not pick the results subdir"
        );
    }

    #[test]
    fn switch_to_cold_tab_queues_pending_load_and_shows_empty() {
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        // Two tabs — first warm (has content), second cold.
        s.tabs.push(TabEntry::open("warm".into(), "hello".into()));
        let mut cold = TabEntry::open("cold".into(), "ignored".into());
        cold.content = None;
        s.tabs.push(cold);
        s.active_tab = 0;
        s.editor_content_synced = false;

        s.switch_to_tab(1);
        // Pending load queued for tab 1; editor gets an empty string
        // immediately so it doesn't appear stuck on the previous tab.
        assert_eq!(s.active_tab, 1);
        assert_eq!(s.tab_content_pending.as_deref(), Some(""));
        let load = s.pending_tab_load.as_ref().expect("pending load queued");
        assert_eq!(load.tab_index, 1);
        assert_eq!(load.name, "cold");
    }

    #[test]
    fn apply_loaded_tab_content_publishes_for_active_tab() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.tabs
            .push(TabEntry::open("only".into(), "placeholder".into()));
        s.tabs[0].content = None;
        s.active_tab = 0;

        s.apply_loaded_tab_content(0, "disk content".into());
        assert_eq!(s.tabs[0].content.as_deref(), Some("disk content"));
        assert_eq!(s.tab_content_pending.as_deref(), Some("disk content"));
    }

    #[test]
    fn apply_loaded_tab_content_stale_switch_does_not_clobber_editor() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.tabs.push(TabEntry::open("a".into(), "a content".into()));
        s.tabs.push(TabEntry::open("b".into(), "b content".into()));
        s.tabs[1].content = None;
        s.active_tab = 0; // looking at tab a
        s.tab_content_pending = None;

        // Slow disk read for tab b finally lands — we're on a now.
        s.apply_loaded_tab_content(1, "b disk".into());
        // Cache updated for future visits to tab b.
        assert_eq!(s.tabs[1].content.as_deref(), Some("b disk"));
        // But the editor (tab_content_pending) is NOT clobbered with
        // b's content — we're viewing a.
        assert!(s.tab_content_pending.is_none());
    }

    #[test]
    fn cancel_control_flag_set_and_reset() {
        let c = CancelControl::default();
        assert!(!c.is_cancelled());
        c.cancel();
        assert!(c.is_cancelled());
        c.reset();
        assert!(!c.is_cancelled());
    }

    #[tokio::test]
    async fn cancel_control_cancelled_future_resolves_after_cancel() {
        let c = std::sync::Arc::new(CancelControl::default());
        let c2 = c.clone();
        let waiter = tokio::spawn(async move { c2.cancelled().await });
        // Tiny yield so the waiter enters the Notify await.
        tokio::task::yield_now().await;
        c.cancel();
        tokio::time::timeout(std::time::Duration::from_millis(100), waiter)
            .await
            .expect("cancelled() should resolve after cancel()")
            .expect("waiter task ok");
    }

    #[tokio::test]
    async fn cancel_control_cancelled_future_resolves_if_already_cancelled() {
        let c = CancelControl::default();
        c.cancel();
        // Should return immediately without timing out.
        tokio::time::timeout(std::time::Duration::from_millis(50), c.cancelled())
            .await
            .expect("cancelled() should resolve immediately when flag is already set");
    }

    #[test]
    fn query_in_flight_true_during_batch_or_loading_tab() {
        use crate::state::{
            ResultsPane,
            ResultsTab,
        };
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        assert!(!s.query_in_flight());
        s.batch_in_progress = true;
        assert!(s.query_in_flight());
        s.batch_in_progress = false;
        s.result_tabs.push(ResultsTab {
            query: "q".into(),
            kind: ResultsPane::Loading,
            cursor: crate::state::ResultsCursor::Query,
            scroll: 0,
            col_scroll: 0,
            saved_filename: None,
            selection: None,
        });
        assert!(s.query_in_flight());
    }

    #[test]
    fn schema_snapshot_for_rebuild_returns_none_when_clean() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        assert!(s.schema_snapshot_for_rebuild().is_none());
    }

    #[test]
    fn schema_snapshot_for_rebuild_yields_once_and_marks_in_flight() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_cache_dirty = true;
        let snap = s.schema_snapshot_for_rebuild();
        assert!(snap.is_some());
        assert!(s.schema_rebuild_in_flight);
        assert!(!s.schema_cache_dirty, "dirty cleared on snapshot");
        // Second call returns None because in_flight blocks it.
        s.schema_cache_dirty = true;
        assert!(s.schema_snapshot_for_rebuild().is_none());
    }

    #[test]
    fn apply_schema_cache_rebuild_clears_in_flight_and_installs_caches() {
        use crate::schema::{
            SchemaItemKind,
            SchemaTreeItem,
        };
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_rebuild_in_flight = true;
        let items = vec![SchemaTreeItem {
            label: "x".into(),
            depth: 0,
            node_path: vec![0],
            name: "x".into(),
            kind: SchemaItemKind::Database,
        }];
        s.apply_schema_cache_rebuild(items.clone(), items.clone(), vec!["x".into()]);
        assert!(!s.schema_rebuild_in_flight);
        assert_eq!(s.schema_identifier_cache.len(), 1);
    }

    #[test]
    fn apply_schema_cache_rebuild_bumps_gen_and_prelowers() {
        use crate::schema::{
            SchemaItemKind,
            SchemaTreeItem,
        };
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let g0 = s.schema_gen();
        let items = vec![SchemaTreeItem {
            label: "My DB".into(),
            depth: 0,
            node_path: vec![0],
            name: "My DB".into(),
            kind: SchemaItemKind::Database,
        }];
        let all = items.clone();
        s.apply_schema_cache_rebuild(items, all.clone(), vec!["My DB".into()]);
        // The wholesale items-cache replacement must invalidate the render-side
        // filter cache keyed on the generation.
        assert!(s.schema_gen() > g0);
        // The pre-lowered list parallels `all_schema_items()`: same length,
        // each entry the trimmed, lowercased label.
        let lowered = s.all_schema_items_lowered();
        assert_eq!(lowered, ["my db".to_string()].as_slice());
        assert_eq!(lowered.len(), s.all_schema_items().len());
        for (i, item) in all.iter().enumerate() {
            assert_eq!(item.label.trim().to_lowercase(), lowered[i]);
        }
    }

    #[test]
    fn prepare_save_active_tab_leaves_dirty_until_marked() {
        use std::sync::Arc;
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let mut tab = TabEntry::open("scratch_split".into(), "old".into());
        tab.dirty = true;
        s.tabs.push(tab);
        s.active_tab = 0;
        s.editor_content = Arc::new("new".into());
        s.editor_content_synced = true;

        let pending = s.prepare_save_active_tab().expect("prepare should succeed");
        assert_eq!(pending.name, "scratch_split");
        assert_eq!(pending.content, "new");
        assert_eq!(pending.tab_index, Some(0));
        // In-memory snapshot updated, but dirty stays set until the
        // disk write lands and we explicitly mark.
        assert_eq!(s.tabs[0].content.as_deref(), Some("new"));
        assert!(s.tabs[0].dirty, "dirty flag must stay set pre-commit");

        pending.commit().unwrap();
        s.mark_tab_saved(0);
        assert!(!s.tabs[0].dirty);
    }

    #[test]
    fn save_active_tab_falls_back_to_tab_content_when_not_synced() {
        use std::sync::Arc;
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.tabs.push(TabEntry::open(
            "scratch_unsynced".into(),
            "cached content".to_string(),
        ));
        s.active_tab = 0;
        s.editor_content = Arc::new("fresh edit but not synced".to_string());
        s.editor_content_synced = false;
        let _ = s.save_active_tab();
        // Fall back to the cached tab.content so a freshly loaded tab
        // doesn't get clobbered with whatever `editor_content` held
        // before the TUI sync happened (startup race).
        assert_eq!(s.tabs[0].content.as_deref(), Some("cached content"));
    }

    #[test]
    fn validate_connection_url_accepts_supported_schemes() {
        assert!(validate_connection_url("mysql://user:pass@localhost/db").is_ok());
        assert!(validate_connection_url("mariadb://localhost/db").is_ok());
        assert!(validate_connection_url("postgres://localhost/db").is_ok());
        assert!(validate_connection_url("postgresql://localhost/db").is_ok());
        assert!(validate_connection_url("sqlite:///path/to/file.db").is_ok());
        assert!(validate_connection_url("sqlite::memory:").is_ok());
        assert!(validate_connection_url("duckdb::memory:").is_ok());
        assert!(validate_connection_url("duckdb:/tmp/foo.duckdb").is_ok());
    }

    #[test]
    fn validate_connection_url_rejects_missing_scheme() {
        let err = validate_connection_url("localhost/db").unwrap_err();
        assert!(err.contains("scheme"), "got: {err}");
    }

    #[test]
    fn validate_connection_url_rejects_unknown_scheme() {
        let err = validate_connection_url("oracle://h/db").unwrap_err();
        assert!(err.contains("oracle"), "got: {err}");
    }

    #[test]
    fn validate_connection_url_rejects_missing_authority() {
        let err = validate_connection_url("mysql://").unwrap_err();
        assert!(err.contains("host"), "got: {err}");
    }

    #[test]
    fn validate_connection_url_rejects_single_colon_form_for_network_schemes() {
        let err = validate_connection_url("mysql:localhost/db").unwrap_err();
        assert!(err.contains("mysql://"), "got: {err}");
    }

    #[test]
    fn url_has_plaintext_password_detects_userinfo_password() {
        assert!(url_has_plaintext_password("mysql://user:pass@h/db"));
        assert!(url_has_plaintext_password("postgres://u:p@h:5432/db"));
    }

    #[test]
    fn url_has_plaintext_password_ignores_userless_url() {
        assert!(!url_has_plaintext_password("mysql://host/db"));
        assert!(!url_has_plaintext_password("mysql://user@host/db"));
        assert!(!url_has_plaintext_password("mysql://user:@host/db"));
        assert!(!url_has_plaintext_password("sqlite:///tmp/x.db"));
    }

    #[test]
    fn url_has_plaintext_password_ignores_path_colon_after_at() {
        // The `:5432` in the host portion isn't a password.
        assert!(!url_has_plaintext_password(
            "mysql://user@host:5432/db?foo=bar"
        ));
    }

    #[test]
    fn delete_selected_connection_arms_first_then_commits_second() {
        // The commit deletes the connection file and its keyring entry,
        // so it must hit the test config dir and the mock keyring.
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![
            crate::config::ConnectionConfig {
                name: "alpha".into(),
                url: "sqlite::memory:".into(),
                tls: None,
            },
            crate::config::ConnectionConfig {
                name: "beta".into(),
                url: "sqlite::memory:".into(),
                tls: None,
            },
        ];
        s.connection_switcher_cursor = 0;
        // First press arms — entry stays in the list.
        s.delete_selected_connection().unwrap();
        assert_eq!(s.connection_delete_armed.as_deref(), Some("alpha"));
        assert_eq!(s.available_connections.len(), 2);
        assert!(s.status_message.is_some());
        // Second press commits.
        s.delete_selected_connection().unwrap();
        assert!(s.connection_delete_armed.is_none());
        assert_eq!(s.available_connections.len(), 1);
        assert_eq!(s.available_connections[0].name, "beta");
    }

    #[test]
    fn moving_selection_disarms_pending_delete() {
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![
            crate::config::ConnectionConfig {
                name: "alpha".into(),
                url: "sqlite::memory:".into(),
                tls: None,
            },
            crate::config::ConnectionConfig {
                name: "beta".into(),
                url: "sqlite::memory:".into(),
                tls: None,
            },
        ];
        s.delete_selected_connection().unwrap();
        assert!(s.connection_delete_armed.is_some());
        s.switcher_down();
        assert!(s.connection_delete_armed.is_none());
        assert_eq!(s.available_connections.len(), 2);
    }

    /// Global lock + shared config tempdir for tests that exercise
    /// `save_connection` / `load_connections`. The `CONFIG_DIR_OVERRIDE`
    /// OnceLock in sqeel-config is first-call-wins per process, so all
    /// tests that touch it must share one tempdir (kept alive in the static)
    /// and serialise via this mutex.
    static CONFIG_TEST_DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    static CONFIG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Acquire the config-test mutex and return the shared tempdir path +
    /// the guard so the caller holds the lock for the test's duration.
    fn lock_config_dir() -> std::sync::MutexGuard<'static, ()> {
        let guard = CONFIG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // First caller creates the dir and sets the OnceLock; subsequent
        // callers reuse the same dir (it stays alive for the process lifetime).
        CONFIG_TEST_DIR.get_or_init(|| {
            let dir = tempfile::tempdir().expect("config tempdir");
            crate::config::set_config_dir_override(dir.path().to_path_buf());
            dir
        });
        guard
    }

    /// Install the in-process mock keyring store so tests don't touch the real
    /// OS keyring. Mirrors `sqeel_config::install_mock_keyring` which is only
    /// available inside sqeel-config's own test compilation unit.
    fn install_mock_keyring() {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let store =
                keyring_core::mock::Store::new().expect("mock keyring store creation failed");
            keyring_core::set_default_store(store);
        });
    }

    #[test]
    fn tab_cycles_skip_tls_for_sqlite() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_url = "sqlite::memory:".into();
        s.add_connection_field = AddConnectionField::Name;
        // Name → Url
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Url);
        // Url → Password
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Password);
        // Password → Name (no TLS fields for sqlite)
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Name);
    }

    #[test]
    fn tab_cycles_include_tls_for_postgres() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_url = "postgres://user@localhost/mydb".into();
        s.add_connection_field = AddConnectionField::Name;
        // Name → Url → Password → CaCert → ClientCert → ClientKey → VerifyMode → Name
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Url);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Password);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::CaCert);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::ClientCert);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::ClientKey);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::VerifyMode);
        s.add_connection_tab();
        assert_eq!(s.add_connection_field, AddConnectionField::Name);
    }

    #[test]
    fn a_password_from_the_form_reaches_the_keyring_and_this_session() {
        install_mock_keyring();
        let _guard = lock_config_dir();

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "form_pw".into();
        s.add_connection_url = "postgres://user@localhost/db".into();
        s.add_connection_password = "s3cret".into();
        s.save_new_connection().unwrap();

        let entry = keyring_core::Entry::new("sqeel", "form_pw").unwrap();
        assert_eq!(entry.get_password().unwrap(), "s3cret");
        assert_eq!(
            s.available_connections[0].url,
            "postgres://user:s3cret@localhost/db"
        );
        assert_eq!(
            s.pending_reconnect,
            Some(ConnectTarget::Saved("form_pw".into()))
        );
        let notice = s.notice.clone().expect("the user must be told");
        assert!(notice.contains("OS keyring"), "{notice}");
        assert!(!notice.contains("s3cret"), "{notice}");
        let _ = crate::config::delete_connection("form_pw");
    }

    #[test]
    fn a_keyring_failure_keeps_the_password_and_says_where() {
        install_mock_keyring();
        let _guard = lock_config_dir();

        fail_next_keyring_call("no_kr");
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "no_kr".into();
        s.add_connection_url = "postgres://user@localhost/db".into();
        s.add_connection_password = "s3cret".into();
        s.save_new_connection().unwrap();

        let notice = s.notice.clone().expect("the user must be told");
        assert!(notice.contains("no_kr.toml"), "{notice}");
        assert!(!notice.contains("s3cret"), "{notice}");
        let conns = crate::config::load_connections().unwrap().0;
        let conn = conns.iter().find(|c| c.name == "no_kr").unwrap();
        assert_eq!(conn.url, "postgres://user:s3cret@localhost/db");
        let _ = crate::config::delete_connection("no_kr");
    }

    #[test]
    fn the_edit_form_keeps_a_saved_password_out_of_the_url_row() {
        install_mock_keyring();
        let _guard = lock_config_dir();

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![crate::config::ConnectionConfig {
            name: "edit_pw".into(),
            url: "postgres://user:s3cret@localhost/db".into(),
            tls: None,
        }];
        s.open_edit_connection();
        assert_eq!(s.add_connection_url, "postgres://user@localhost/db");
        assert_eq!(s.add_connection_password, "s3cret");

        s.save_new_connection().unwrap();
        let entry = keyring_core::Entry::new("sqeel", "edit_pw").unwrap();
        assert_eq!(entry.get_password().unwrap(), "s3cret");

        // Emptying the field removes the password for good.
        s.open_edit_connection();
        s.add_connection_password.clear();
        s.save_new_connection().unwrap();
        assert!(matches!(
            entry.get_password(),
            Err(keyring_core::Error::NoEntry)
        ));
        assert_eq!(
            s.available_connections[0].url,
            "postgres://user@localhost/db"
        );
        let _ = crate::config::delete_connection("edit_pw");
    }

    /// Fill the form and save it as a new connection.
    fn add_connection(s: &mut AppState, name: &str, url: &str) -> anyhow::Result<()> {
        s.open_add_connection();
        s.add_connection_name = name.into();
        s.add_connection_url = url.into();
        s.save_new_connection()
    }

    fn keyring_of(name: &str) -> keyring_core::Entry {
        keyring_core::Entry::new("sqeel", name).unwrap()
    }

    /// Make the next keyring call for `name` fail, as a locked or absent
    /// keyring does.
    fn fail_next_keyring_call(name: &str) {
        let entry = keyring_of(name);
        let cred: &keyring_core::mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(keyring_core::Error::NoStorageAccess("locked".into()));
    }

    #[test]
    fn a_new_connection_drops_a_leftover_keyring_entry() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("leftover_add");
        keyring_of("leftover_add")
            .set_password("old-server")
            .unwrap();

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        add_connection(&mut s, "leftover_add", "postgres://user@elsewhere/db").unwrap();

        assert!(matches!(
            keyring_of("leftover_add").get_password(),
            Err(keyring_core::Error::NoEntry)
        ));
        let _ = crate::config::delete_connection("leftover_add");
    }

    #[test]
    fn a_rename_drops_a_leftover_keyring_entry_under_the_new_name() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        add_connection(&mut s, "leftover_from", "postgres://user@localhost/db").unwrap();
        keyring_of("leftover_to")
            .set_password("old-server")
            .unwrap();

        s.open_edit_connection();
        s.add_connection_name = "leftover_to".into();
        s.save_new_connection().unwrap();

        assert!(matches!(
            keyring_of("leftover_to").get_password(),
            Err(keyring_core::Error::NoEntry)
        ));
        let _ = crate::config::delete_connection("leftover_to");
    }

    #[test]
    fn an_edit_keeps_a_password_it_never_saw() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        add_connection(&mut s, "unseen", "postgres://user@localhost/db").unwrap();
        // The keyring could not be read at load, so the URL has no password.
        keyring_of("unseen").set_password("s3cret").unwrap();

        s.open_edit_connection();
        s.add_connection_url = "postgres://user@elsewhere/db".into();
        s.save_new_connection().unwrap();

        assert_eq!(keyring_of("unseen").get_password().unwrap(), "s3cret");
        let notice = s.notice.clone().expect("a notice");
        assert!(
            notice.contains("password saved for `unseen` still applies"),
            "{notice}"
        );
        assert!(!notice.contains("s3cret"), "{notice}");
        let _ = crate::config::delete_connection("unseen");
    }

    #[test]
    fn an_edit_warns_when_the_keyring_cannot_say_what_it_holds() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        add_connection(&mut s, "unsaid", "postgres://user@localhost/db").unwrap();
        // Nothing saved and a keyring that says so: nothing to warn about.
        s.open_edit_connection();
        s.save_new_connection().unwrap();
        assert_eq!(s.notice, None);

        fail_next_keyring_call("unsaid");
        s.open_edit_connection();
        s.save_new_connection().unwrap();

        let notice = s.notice.clone().expect("a notice");
        assert!(
            notice.contains("Any password saved for `unsaid` still applies"),
            "{notice}"
        );
        assert!(notice.contains("locked"), "{notice}");
        let _ = crate::config::delete_connection("unsaid");
    }

    #[test]
    fn a_failed_cleanup_is_reported_only_for_a_url_that_is_looked_up() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();

        fail_next_keyring_call("nameless");
        add_connection(&mut s, "nameless", "postgres://localhost/db").unwrap();
        assert_eq!(s.notice, None);

        fail_next_keyring_call("named");
        add_connection(&mut s, "named", "postgres://user@localhost/db").unwrap();
        let notice = s.notice.clone().expect("a notice");
        assert!(notice.contains("may still hold a password"), "{notice}");
        let _ = crate::config::delete_connection("nameless");
        let _ = crate::config::delete_connection("named");
    }

    #[test]
    fn a_name_another_connection_has_is_refused_whatever_its_case() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        add_connection(&mut s, "taken", "postgres://user@localhost/db").unwrap();
        keyring_of("taken").set_password("s3cret").unwrap();

        let err = add_connection(&mut s, "TAKEN", "postgres://user@elsewhere/db").unwrap_err();

        assert!(err.to_string().contains("already has that name"), "{err}");
        assert_eq!(s.available_connections.len(), 1);
        assert_eq!(keyring_of("taken").get_password().unwrap(), "s3cret");
        let _ = crate::config::delete_connection("taken");
    }

    #[test]
    fn a_retry_names_an_unsaved_url_without_its_password() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.schema_connect_target = Some(ConnectTarget::for_url(
            &[],
            None,
            "postgres://u:s3cret@h/db",
        ));

        assert!(s.retry_connection());

        let status = s.status_message.clone().unwrap();
        assert!(!status.contains("s3cret"), "{status}");
    }

    #[test]
    fn a_session_names_no_password() {
        let _guard = lock_config_dir();
        let url = "postgres://u:s3cret@h/db";
        crate::config::save_session(
            url,
            0,
            None,
            Vec::new(),
            Focus::Editor,
            None,
            vec![
                crate::config::TabCursor {
                    name: "a.sql".into(),
                    row: 0,
                    col: 0,
                    connection: Some(url.into()),
                },
                crate::config::TabCursor {
                    name: "b.sql".into(),
                    row: 0,
                    col: 0,
                    connection: Some("me@prod".into()),
                },
            ],
            0,
            Vec::new(),
            0,
        )
        .unwrap();

        let session = crate::config::load_session_data();

        let masked = "postgres://u:***@h/db";
        assert_eq!(session.connection.as_deref(), Some(masked));
        assert_eq!(session.tab_cursors[0].connection.as_deref(), Some(masked));
        assert_eq!(
            session.tab_cursors[1].connection.as_deref(),
            Some("me@prod")
        );
    }

    #[test]
    fn dismissing_messages_keeps_an_armed_delete_question() {
        let _data = crate::persistence::lock_test_data_dir();
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![crate::config::ConnectionConfig {
            name: "alpha".into(),
            url: "sqlite::memory:".into(),
            tls: None,
        }];
        s.notice = Some("saved".into());
        s.delete_selected_connection().unwrap();
        s.dismiss_messages();
        assert!(s.notice.is_none());
        assert!(s.status_message.is_some());
        s.disarm_connection_delete();
        s.set_status("Connected: alpha");
        s.dismiss_messages();
        assert!(s.status_message.is_none());
    }

    #[test]
    fn edit_connection_bad_rename_keeps_original() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("keep_me");

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "keep_me".into();
        s.add_connection_url = "postgres://user@localhost/db".into();
        s.add_connection_password = String::new();
        s.save_new_connection().unwrap();

        s.edit_connection_original_name = Some("keep_me".into());
        s.add_connection_name = "bad name!".into();
        let err = s.save_new_connection().unwrap_err();
        assert!(
            err.to_string().contains("only contain"),
            "unexpected error: {err:#}"
        );

        let conns = crate::config::load_connections().unwrap().0;
        assert!(
            conns.iter().any(|c| c.name == "keep_me"),
            "original connection must survive a failed rename; got: {conns:#?}"
        );
        let _ = crate::config::delete_connection("keep_me");
    }

    #[test]
    fn edit_connection_rename_moves_file_and_keyring() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("old_name");
        let _ = crate::config::delete_connection("new_name");

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "old_name".into();
        s.add_connection_url = "postgres://user@localhost/db".into();
        s.add_connection_password = String::new();
        s.save_new_connection().unwrap();

        s.edit_connection_original_name = Some("old_name".into());
        s.add_connection_name = "new_name".into();
        s.save_new_connection().unwrap();

        let conns = crate::config::load_connections().unwrap().0;
        assert!(
            conns.iter().any(|c| c.name == "new_name"),
            "renamed connection not found; got: {conns:#?}"
        );
        assert!(
            !conns.iter().any(|c| c.name == "old_name"),
            "old name must be gone; got: {conns:#?}"
        );
        let _ = crate::config::delete_connection("new_name");
    }

    #[test]
    fn save_new_connection_persists_tls() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        // Clean up any leftovers from a previous run in this process.
        let _ = crate::config::delete_connection("tls_pg");

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "tls_pg".into();
        s.add_connection_url = "postgres://user@localhost/mydb".into();
        s.add_connection_password = String::new();
        s.add_connection_ca_cert = "/etc/ssl/ca.pem".into();
        s.add_connection_ca_cert_cursor = 14;
        s.add_connection_client_cert = "/etc/ssl/client.crt".into();
        s.add_connection_client_cert_cursor = 19;
        s.add_connection_client_key = "/etc/ssl/client.key".into();
        s.add_connection_client_key_cursor = 19;
        s.add_connection_verify_mode = Some(sqeel_config::TlsVerifyMode::Skip);

        s.save_new_connection().unwrap();

        // Re-load from disk and assert TLS round-trips.
        let conns = crate::config::load_connections().unwrap().0;
        let conn = conns
            .iter()
            .find(|c| c.name == "tls_pg")
            .expect("tls_pg not found");
        let tls = conn.tls.as_ref().expect("tls must be Some");
        assert_eq!(
            tls.ca_cert,
            Some(std::path::PathBuf::from("/etc/ssl/ca.pem"))
        );
        assert_eq!(
            tls.client_cert,
            Some(std::path::PathBuf::from("/etc/ssl/client.crt"))
        );
        assert_eq!(
            tls.client_key,
            Some(std::path::PathBuf::from("/etc/ssl/client.key"))
        );
        assert_eq!(tls.verify_mode, Some(sqeel_config::TlsVerifyMode::Skip));
        // Cleanup for test isolation within this process.
        let _ = crate::config::delete_connection("tls_pg");
    }

    #[test]
    fn save_new_connection_omits_tls_for_sqlite() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("no_tls_sqlite");

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "no_tls_sqlite".into();
        s.add_connection_url = "sqlite::memory:".into();
        s.add_connection_password = String::new();
        // Even if TLS fields are populated, sqlite ignores them.
        s.add_connection_ca_cert = "/etc/ssl/ca.pem".into();
        s.add_connection_verify_mode = Some(sqeel_config::TlsVerifyMode::Skip);

        s.save_new_connection().unwrap();

        let conns = crate::config::load_connections().unwrap().0;
        let conn = conns
            .iter()
            .find(|c| c.name == "no_tls_sqlite")
            .expect("no_tls_sqlite not found");
        assert!(
            conn.tls.is_none(),
            "sqlite connection must have no tls block; got: {:?}",
            conn.tls
        );
        let _ = crate::config::delete_connection("no_tls_sqlite");
    }

    #[test]
    fn an_edit_or_delete_lets_go_of_the_live_connection() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("live");

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "live".into();
        s.add_connection_url = "postgres://user@localhost/db".into();
        s.save_new_connection().unwrap();
        let (handles, _queries, _loads) = registry_handles();
        let warm = |s: &mut AppState| {
            s.connection_registry.insert("live".into(), handles.clone());
            s.active_connection = Some("live".into());
            s.query_tx = Some(handles.query_tx.clone());
            s.notice = None;
            s.pending_sqls_stop = None;
        };

        // Saved as it was: the pool stays.
        warm(&mut s);
        s.open_edit_connection();
        s.save_new_connection().unwrap();
        assert!(s.connection_registry.contains_key("live"));

        // A changed table.
        s.open_edit_connection();
        s.add_connection_toggle_verify_mode();
        s.save_new_connection().unwrap();
        assert!(!s.connection_registry.contains_key("live"));
        assert!(s.query_tx.is_none());
        assert_eq!(s.pending_sqls_stop, Some(SqlsStop::Closed));
        let notice = s.notice.clone().expect("the user must be told");
        assert!(notice.contains("Select `live` again"), "{notice}");

        // A delete.
        warm(&mut s);
        s.delete_selected_connection().unwrap();
        s.delete_selected_connection().unwrap();
        assert!(!s.connection_registry.contains_key("live"));
        assert!(s.query_tx.is_none());
        let notice = s.notice.clone().expect("the user must be told");
        assert!(notice.contains("Disconnected from `live`"), "{notice}");
    }

    #[test]
    fn a_full_verify_mode_without_certificate_paths_is_saved() {
        install_mock_keyring();
        let _guard = lock_config_dir();
        let _ = crate::config::delete_connection("tls_full");
        let saved_tls = || {
            let conns = crate::config::load_connections().unwrap().0;
            let conn = conns.into_iter().find(|c| c.name == "tls_full");
            conn.expect("tls_full not found").tls
        };

        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.add_connection_name = "tls_full".into();
        s.add_connection_url = "postgres://user@localhost/mydb".into();

        // Left alone, the form asks for nothing, and an edit keeps it so.
        s.save_new_connection().unwrap();
        assert_eq!(saved_tls(), None);
        s.open_edit_connection();
        s.save_new_connection().unwrap();
        assert_eq!(saved_tls(), None);

        s.open_edit_connection();
        s.add_connection_toggle_verify_mode();
        s.save_new_connection().unwrap();
        assert_eq!(
            saved_tls().and_then(|tls| tls.verify_mode),
            Some(sqeel_config::TlsVerifyMode::Full)
        );
        let _ = crate::config::delete_connection("tls_full");
    }

    #[test]
    fn set_diagnostics_ignores_identical_publish() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        let d1 = Diagnostic {
            line: 1,
            col: 2,
            end_line: 3,
            end_col: 4,
            message: "syntax error".into(),
            severity: DiagnosticSeverity::ERROR,
        };
        s.set_diagnostics(vec![d1.clone()]);
        // TUI diagnostics arm: `if s.lsp_diagnostics != diags` — an identical
        // re-publish (sqls re-publishes after every didChange) must compare
        // equal so the guard skips the write + redraw.
        assert_eq!(s.lsp_diagnostics, vec![d1.clone()]);
        s.set_diagnostics(vec![d1.clone()]);
        assert_eq!(s.lsp_diagnostics, vec![d1.clone()]);
        // A real change compares unequal, so the guard still redraws.
        let d2 = Diagnostic {
            message: "different message".into(),
            ..d1
        };
        assert_ne!(s.lsp_diagnostics, vec![d2]);
    }

    #[test]
    fn merge_db_list_orders_by_new_list() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.set_schema_nodes(vec![
            SchemaNode::Database {
                name: "a".into(),
                expanded: false,
                tables: vec![],
                tables_loaded_at: None,
            },
            SchemaNode::Database {
                name: "b".into(),
                expanded: false,
                tables: vec![],
                tables_loaded_at: None,
            },
            SchemaNode::Database {
                name: "c".into(),
                expanded: false,
                tables: vec![],
                tables_loaded_at: None,
            },
            SchemaNode::Database {
                name: "d".into(),
                expanded: false,
                tables: vec![],
                tables_loaded_at: None,
            },
        ]);

        // Reversed + reordered new list; `d` is missing from it and must be
        // dropped by the retain, so the sort only ever sees list members.
        let new_names: Vec<String> = ["b", "a", "c"].iter().map(|n| (*n).into()).collect();
        assert!(s.merge_db_list(&new_names));

        let got: Vec<&str> = s.schema_nodes.iter().map(|n| n.name()).collect();
        assert_eq!(got, vec!["b", "a", "c"]);
    }

    #[test]
    fn contains_lowercase_matches_naive() {
        let cases: &[(&str, &str)] = &[
            ("", ""),             // empty needle
            ("", "x"),            // empty hay, non-empty needle
            ("SELECT", "select"), // ASCII mixed case
            ("select", "SELECT"), // non-lowercase needle matches nothing
            ("abc", "abcd"),      // needle longer than hay
            ("a😀b", "😀"),       // astral hay char
            ("😀a", "a"),
            ("İ", "i\u{307}"),   // İ → "i" + U+0307, full expansion
            ("İ", "\u{307}"),    // match starting mid-expansion
            ("İx", "i\u{307}x"), // expansion spanning into next hay char
            ("İİ", "i\u{307}i\u{307}"),
            ("STRAẞE", "straße"), // ẞ → "ss": lowered is "strasse"
            ("straße", "STRAẞE"),
            ("SELECTION", "select"), // partial-word match
            ("abc", "bc"),
            ("abc", "abc"), // needle equal to hay
            ("ab", "abc"),  // hay shorter than needle
            ("xİ", "İ"),
            ("aaa", "a"),
            ("aaa", "aa"),
        ];
        for (hay, needle) in cases {
            assert_eq!(
                contains_lowercase(hay, needle),
                hay.to_lowercase().contains(needle),
                "hay={hay:?} needle={needle:?}",
            );
        }
    }
}
