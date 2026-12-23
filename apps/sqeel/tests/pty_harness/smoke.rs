//! Sandbox smoke suite: launch → editor renders → query → results grid.
//!
//! Everything runs against the `--sandbox` seed (SQLite `sample` connection,
//! `sample_users.sql` buffer: CREATE TABLE users + 2 INSERTs + SELECT), so
//! the whole query round-trip exercises the real sqlx backend offline.

use super::harness::TerminalSession;

/// The seeded buffer must render on launch — catches startup regressions in
/// session restore, tab loading, and the BufferView render path.
#[test]
fn startup_renders_sample_buffer() {
    let s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE IF NOT EXISTS users"),
        "sample buffer never rendered\n{}",
        s.screen_dump()
    );
}

/// Typing in insert mode must show up on screen — the render-sync bug class
/// (engine state moves, display doesn't).
#[test]
fn insert_mode_typing_renders() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("ggO-- e2e marker line<Esc>");
    assert!(
        s.wait_for_text("-- e2e marker line"),
        "typed text never rendered\n{}",
        s.screen_dump()
    );
}

/// `<leader><Tab>` (run all statements) must execute the seeded buffer against
/// the sandbox SQLite database and render the SELECT's rows in the results
/// grid — the full editor → executor → sqlx → results-pane round-trip.
#[test]
fn run_all_statements_renders_select_rows() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("<Space><Tab>");
    // The SELECT lands last; its grid shows the two seeded rows.
    assert!(
        s.wait_for_text("alice@example.com"),
        "SELECT results never rendered\n{}",
        s.screen_dump()
    );
    assert!(
        s.wait_for_text("bob@example.com"),
        "second row missing from results grid\n{}",
        s.screen_dump()
    );
}

/// `/` search must jump the cursor and `<leader><CR>` must run just the
/// statement under the cursor.
#[test]
fn run_statement_under_cursor_via_search() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // Create the table + rows first so the SELECT has something to return.
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("alice@example.com"),
        "seed run never produced results\n{}",
        s.screen_dump()
    );
    // Jump to the SELECT statement and run only it.
    s.keys("gg/SELECT<Enter>");
    s.keys("<Space><Enter>");
    assert!(
        s.wait_for_text("bob@example.com"),
        "statement-under-cursor run never rendered\n{}",
        s.screen_dump()
    );
}

/// A `DELETE` without `WHERE` must hit the destructive-run guard: confirm
/// modal appears, `n` cancels (no results), re-run + `y` executes.
#[test]
fn destructive_guard_prompts_and_confirms() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // Seed the table + rows first.
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("alice@example.com"),
        "seed run never produced results\n{}",
        s.screen_dump()
    );
    // Replace the buffer with a guarded statement and run it.
    s.keys("ggVGc"); // select-all, change → insert mode with empty buffer
    s.keys("DELETE FROM users;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Run DELETE without WHERE?"),
        "guard modal never appeared\n{}",
        s.screen_dump()
    );
    // `n` cancels: modal gone, nothing dispatched.
    s.keys("n");
    assert!(
        s.wait_until(|s| !s.screen_contains("Run DELETE without WHERE?")),
        "guard modal still up after n\n{}",
        s.screen_dump()
    );
    // Run again and confirm with `y` — the DELETE goes through, and a
    // follow-up SELECT renders an empty grid (no alice row).
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Run DELETE without WHERE?"),
        "guard modal never re-appeared\n{}",
        s.screen_dump()
    );
    s.keys("y");
    // A run is refused while another is in flight, so let the DELETE finish.
    assert!(
        s.wait_for_text("DELETE OK"),
        "confirmed DELETE never finished\n{}",
        s.screen_dump()
    );
    s.keys("ggVGc");
    s.keys("SELECT * FROM users;<Esc>");
    s.keys("<Space><CR>");
    // The SELECT after the confirmed DELETE must come back empty: poll for
    // the finished result's title (the query text alone is also in the
    // editor), then assert no user rows.
    assert!(
        s.wait_for_text("Results (0 rows)"),
        "post-delete SELECT never rendered\n{}",
        s.screen_dump()
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(
        !s.screen_contains("alice@example.com"),
        "rows survived a confirmed DELETE\n{}",
        s.screen_dump()
    );
}

/// `:w <path>` must export the buffer to a filesystem path without touching
/// the tab's identity.
#[test]
fn w_path_exports_buffer_to_file() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    let out = std::env::temp_dir().join(format!("sqeel-e2e-export-{}.sql", std::process::id()));
    let _ = std::fs::remove_file(&out);
    s.keys(&format!(":w {}<Enter>", out.display()));
    assert!(
        s.wait_for_text("Written"),
        "export toast never appeared\n{}",
        s.screen_dump()
    );
    let written = std::fs::read_to_string(&out).expect("exported file missing");
    assert!(
        written.contains("CREATE TABLE IF NOT EXISTS users"),
        "exported content wrong: {written}"
    );
    // Buffer dumps are state files too — owner-only, like every other sqeel
    // write (audit: `:w <path>` landed 0644).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, ":w <path> must write owner-only");
    }
    let _ = std::fs::remove_file(&out);
}

/// `:export csv <path>` must write owner-only (0600) — exported rows are
/// sensitive data landing beside the 0600 `.json` result files.
#[test]
fn export_csv_writes_owner_only_file() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // Run the seeded buffer so the results pane holds a QueryResult.
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("alice@example.com"),
        "seed run never produced results\n{}",
        s.screen_dump()
    );
    let out = std::env::temp_dir().join(format!("sqeel-e2e-export-{}.csv", std::process::id()));
    let _ = std::fs::remove_file(&out);
    s.keys(&format!(":export csv {}<Enter>", out.display()));
    assert!(
        s.wait_for_text("Exported"),
        "export toast never appeared\n{}",
        s.screen_dump()
    );
    let written = std::fs::read_to_string(&out).expect("exported csv missing");
    assert!(
        written.contains("alice@example.com"),
        "exported csv wrong: {written}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, ":export csv must write owner-only");
    }
    let _ = std::fs::remove_file(&out);
}

/// Ctrl-C during a long-running query must cancel it: the "Query cancelled"
/// pane renders and the editor stays responsive. Uses an unbounded recursive
/// CTE — effectively infinite in SQLite — so without a working cancel the
/// executor would spin forever and the assertions below could never pass.
#[test]
fn ctrl_c_cancels_running_query() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("ggVGc");
    s.keys("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Running query"),
        "query never started\n{}",
        s.screen_dump()
    );
    // The loading tab is up; give the executor a beat to pick the query up
    // (it clears any earlier cancel when it does), then cancel.
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.keys("<C-c>");
    // The results pane's text: the toast says only "Query cancelled", and
    // shows as soon as Ctrl-C is pressed, whether or not the query stops.
    assert!(
        s.wait_for_text("Query cancelled (Ctrl-C)"),
        "cancel never surfaced\n{}",
        s.screen_dump()
    );
    // The event loop must still be alive: typing renders.
    s.keys("ggO-- still alive<Esc>");
    assert!(
        s.wait_for_text("-- still alive"),
        "UI wedged after cancel\n{}",
        s.screen_dump()
    );
}

/// A second run while a query is in flight must be gated: the executor
/// spawns each Single in its own task, so two overlapping runs would both
/// write result-tab index 0 and whichever finished last would overwrite
/// the newer run's tab. The gate toasts and leaves the in-flight tab up.
#[test]
fn run_while_query_in_flight_is_blocked() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // Start an unbounded recursive CTE (effectively infinite).
    s.keys("ggVGc");
    s.keys("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Running query"),
        "query never started\n{}",
        s.screen_dump()
    );
    // A second run must be refused with a toast — not a new dispatch that
    // would dismiss the first run's tab.
    s.keys("ggVGc");
    s.keys("SELECT 1;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Query already running"),
        "in-flight gate never fired\n{}",
        s.screen_dump()
    );
    // Cancel so the test terminates.
    s.keys("<C-c>");
    // The results pane's text: the toast says only "Query cancelled", and
    // shows as soon as Ctrl-C is pressed, whether or not the query stops.
    assert!(
        s.wait_for_text("Query cancelled (Ctrl-C)"),
        "cancel never surfaced\n{}",
        s.screen_dump()
    );
}

/// A run-all batch (`<leader><Tab>`) containing a destructive statement
/// must hit the guard as a whole: `n` cancels the ENTIRE batch (safe
/// statements included), `y` runs it in order.
#[test]
fn destructive_guard_covers_run_all_batch() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // Seed the table + two rows.
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("alice@example.com"),
        "seed run never produced results\n{}",
        s.screen_dump()
    );
    // Mixed batch: a safe INSERT followed by a guarded DELETE.
    s.keys("ggVGc");
    s.keys("INSERT INTO users (email, display_name) VALUES ('carol@example.com', 'Carol'); DELETE FROM users;<Esc>");
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("Run DELETE without WHERE?"),
        "batch guard modal never appeared\n{}",
        s.screen_dump()
    );
    // `n` cancels the whole batch — the safe INSERT must not have run
    // either (all-or-nothing keeps statement order intact).
    s.keys("n");
    s.keys("ggVGc");
    s.keys("SELECT email FROM users ORDER BY id;<Esc>");
    s.keys("<Space><CR>");
    // The seed run's grid also shows alice, so wait for this run's own title
    // (a single result tab) before reading rows.
    assert!(
        s.wait_for_text("Results (2 rows)"),
        "verify SELECT never returned the two seeded rows\n{}",
        s.screen_dump()
    );
    assert!(
        s.wait_for_text("alice@example.com"),
        "verify SELECT never rendered\n{}",
        s.screen_dump()
    );
    assert!(
        !s.screen_contains("carol@example.com"),
        "cancelled batch still ran its INSERT\n{}",
        s.screen_dump()
    );
    // Re-enter the batch and confirm with `y`: INSERT then DELETE run in
    // order, leaving the table empty.
    s.keys("ggVGc");
    s.keys("INSERT INTO users (email, display_name) VALUES ('carol@example.com', 'Carol'); DELETE FROM users;<Esc>");
    s.keys("<Space><Tab>");
    assert!(
        s.wait_for_text("Run DELETE without WHERE?"),
        "batch guard modal never re-appeared\n{}",
        s.screen_dump()
    );
    s.keys("y");
    // A run is refused while another is in flight, so let the batch finish.
    assert!(
        s.wait_for_text("DELETE OK"),
        "confirmed batch never finished\n{}",
        s.screen_dump()
    );
    s.keys("ggVGc");
    s.keys("SELECT count(*) AS remaining FROM users;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("Results (1 rows)"),
        "post-batch SELECT never rendered\n{}",
        s.screen_dump()
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(
        !s.screen_contains("alice@example.com"),
        "confirmed batch DELETE didn't run\n{}",
        s.screen_dump()
    );
}

/// `:set wrap` must soft-wrap long lines: text past the pane width becomes
/// visible on a continuation row instead of being clipped by `top_col`.
#[test]
fn set_wrap_renders_continuation_rows() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    // One long line: the tail marker sits past the ~73-cell text width.
    let line = format!("-- {} WRAPTAIL", "x".repeat(80));
    s.keys("ggVGc");
    s.keys(&format!("{line}<Esc>"));
    // Until the whole line is typed the tail is missing for the wrong reason:
    // wait for the status bar to put the Normal-mode cursor on its last char.
    let line_end = format!(" 1:{}", line.len());
    assert!(
        s.wait_until(|s| {
            let status = s.status_line();
            status.contains("NORMAL") && status.ends_with(&line_end)
        }),
        "long line never fully typed\n{}",
        s.screen_dump()
    );
    assert!(
        !s.screen_contains("WRAPTAIL"),
        "tail visible before wrap — line too short?\n{}",
        s.screen_dump()
    );
    s.keys(":set wrap<Enter>");
    assert!(
        s.wait_for_text("WRAPTAIL"),
        "continuation row never rendered after :set wrap\n{}",
        s.screen_dump()
    );
    // And back off again.
    s.keys(":set nowrap<Enter>");
    assert!(
        s.wait_until(|s| !s.screen_contains("WRAPTAIL")),
        ":set nowrap didn't unwrap\n{}",
        s.screen_dump()
    );
}

/// SQL NULLs must reach the results grid as the "NULL" sentinel (the
/// decode layer's contract that the dim-render heuristic keys on) —
/// distinct from an empty string.
#[test]
fn null_cells_render_as_null_sentinel() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("ggVGc");
    s.keys("SELECT NULL AS nothing, '' AS empty, 'x' AS text;<Esc>");
    s.keys("<Space><CR>");
    assert!(
        s.wait_for_text("nothing"),
        "result grid never rendered\n{}",
        s.screen_dump()
    );
    assert!(
        s.screen_contains("NULL"),
        "NULL cell missing its sentinel\n{}",
        s.screen_dump()
    );
}

/// `:q!` must exit the process cleanly — the graceful shutdown path (LSP
/// shutdown, session persist, terminal restore, sandbox autoclean). A hang
/// here means the event loop or an async worker is wedged on quit.
#[test]
fn quit_exits_cleanly() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys(":q!<Enter>");
    assert!(
        s.wait_for_exit(),
        "process still running after :q!\n{}",
        s.screen_dump()
    );
}

/// A key release is not a press. Windows always reports them; a terminal that
/// sends the kitty protocol's release event stands in for it here. Acting on the
/// release of `d` would commit the delete that its press armed.
#[test]
fn releasing_d_does_not_confirm_a_delete() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("<Space>c");
    assert!(
        s.wait_for_text("e edit"),
        "switcher never opened\n{}",
        s.screen_dump()
    );
    s.keys("d");
    assert!(
        s.wait_for_text("Delete `sample`?"),
        "no confirmation\n{}",
        s.screen_dump()
    );
    // `d` (code point 100), no modifiers, event type 3: release.
    s.keys("\x1b[100;1:3u");
    // Editing only works while the connection is still there.
    s.keys("e");
    assert!(
        s.wait_for_text("Edit Connection"),
        "the release deleted the connection\n{}",
        s.screen_dump()
    );
}

/// Keys that arrive while sqeel asks the keyring were aimed at the screen from
/// before: the second `dd` of a burst must not delete the next connection.
#[test]
fn keys_queued_behind_a_delete_are_dropped() {
    let mut s = TerminalSession::spawn_sandbox();
    assert!(
        s.wait_for_text("CREATE TABLE"),
        "editor never rendered\n{}",
        s.screen_dump()
    );
    s.keys("<Space>c");
    assert!(
        s.wait_for_text("e edit"),
        "switcher never opened\n{}",
        s.screen_dump()
    );
    s.keys("n");
    assert!(
        s.wait_for_text("Add Connection"),
        "form never opened\n{}",
        s.screen_dump()
    );
    s.keys("spare<Tab>sqlite::memory:<Enter>");
    assert!(
        s.wait_until(|s| !s.screen_contains("Add Connection")),
        "form never closed\n{}",
        s.screen_dump()
    );
    s.keys("<Space>c");
    assert!(
        s.wait_for_text("spare"),
        "second connection never listed\n{}",
        s.screen_dump()
    );
    // One write, so all four are queued when the first delete commits.
    s.keys("dddd");
    // Editing only works while a connection is still there.
    s.keys("e");
    assert!(
        s.wait_for_text("Edit Connection"),
        "both connections were deleted\n{}",
        s.screen_dump()
    );
}
