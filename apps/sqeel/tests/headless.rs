//! Headless-mode (`-e`) integration tests.
//!
//! Plain subprocess runs against a temp SQLite database — no pty, no TUI —
//! so this suite runs on every platform (unlike the pty e2e suite) and
//! exercises the connect → execute → format → stdout path directly.

use std::process::Command;

fn sqeel() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sqeel"))
}

/// `sqeel` for a run that reads connections: in an empty sandbox, so a test
/// never touches the machine's config or keyring.
fn sandboxed() -> Command {
    let mut command = sqeel();
    command.args(["--sandbox", "--empty"]);
    command
}

/// Temp SQLite URL, unique per test.
fn db_url(tag: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("{tag}.db"));
    let url = format!("sqlite://{}", path.display());
    (dir, url)
}

const SEED: &str = "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT); \
                    INSERT INTO users (email) VALUES ('alice@example.com'); \
                    INSERT INTO users (email) VALUES ('bob@example.com');";

#[test]
fn table_format_prints_header_and_rows() {
    let (_dir, url) = db_url("table");
    let out = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            SEED,
            "-e",
            "SELECT id, email FROM users ORDER BY id;",
        ])
        .output()
        .expect("spawn sqeel");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("id"), "missing header:\n{stdout}");
    assert!(
        stdout.contains("alice@example.com"),
        "missing row:\n{stdout}"
    );
    assert!(stdout.contains("bob@example.com"), "missing row:\n{stdout}");
    // Non-query summaries stay off stdout (pipe purity).
    assert!(
        !stdout.contains("rows affected"),
        "summary leaked to stdout:\n{stdout}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("rows affected"),
        "summary missing from stderr:\n{stderr}"
    );
}

#[test]
fn csv_format_quotes_and_joins() {
    let (_dir, url) = db_url("csv");
    let out = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            "CREATE TABLE t (a TEXT, b TEXT); INSERT INTO t VALUES ('x,y', 'plain');",
            "-e",
            "SELECT a, b FROM t;",
            "--format",
            "csv",
        ])
        .output()
        .expect("spawn sqeel");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("a,b"), "missing csv header:\n{stdout}");
    assert!(
        stdout.contains("\"x,y\",plain"),
        "comma cell not quoted:\n{stdout}"
    );
}

#[test]
fn json_format_emits_row_objects() {
    let (_dir, url) = db_url("json");
    let out = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            "CREATE TABLE t (a TEXT); INSERT INTO t VALUES ('hello');",
            "-e",
            "SELECT a FROM t;",
            "--format",
            "json",
        ])
        .output()
        .expect("spawn sqeel");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout not JSON");
    assert_eq!(v[0]["a"], "hello", "unexpected JSON: {v}");
}

#[test]
fn sql_error_exits_nonzero_with_stderr() {
    let (_dir, url) = db_url("err");
    let out = sandboxed()
        .args(["--url", &url, "-e", "SELECT * FROM missing_table;"])
        .output()
        .expect("spawn sqeel");
    assert!(!out.status.success(), "bad SQL must exit non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("sqeel -e:"),
        "error missing from stderr:\n{stderr}"
    );
    assert!(out.stdout.is_empty(), "stdout should stay empty on error");
}

#[test]
fn no_connection_exits_2() {
    let out = sandboxed()
        .env_remove("DATABASE_URL")
        .args(["-e", "SELECT 1;"])
        .output()
        .expect("spawn sqeel");
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2 without a connection"
    );
}

#[test]
fn error_stops_remaining_statements() {
    let (_dir, url) = db_url("stop");
    let out = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            "CREATE TABLE t (a TEXT); SELECT * FROM missing; INSERT INTO t VALUES ('never');",
            "-e",
            "SELECT count(*) AS n FROM t;",
        ])
        .output()
        .expect("spawn sqeel");
    assert!(!out.status.success());
    // The INSERT after the failing SELECT must not have run.
    let check = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            "SELECT count(*) AS n FROM t;",
            "--format",
            "csv",
        ])
        .output()
        .expect("spawn sqeel");
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(
        stdout.contains("\n0"),
        "statements after the error still ran:\n{stdout}"
    );
}

#[test]
fn completions_flag_emits_shell_script() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish", "nushell"] {
        let out = sqeel()
            .args(["--completions", shell])
            .output()
            .expect("spawn sqeel");
        assert!(out.status.success(), "--completions {shell} failed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("sqeel") && stdout.contains("format"),
            "{shell} completions missing expected tokens:\n{stdout}"
        );
    }
}

#[test]
fn man_flag_emits_troff() {
    let out = sqeel().arg("--man").output().expect("spawn sqeel");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    // A roff request first: nothing else may reach stdout ahead of the page.
    assert!(stdout.starts_with('.'), "not a roff page:\n{stdout}");
    assert!(
        stdout.contains(".TH sqeel 1"),
        "man output missing .TH header:\n{}",
        &stdout[..stdout.len().min(200)]
    );
    assert!(
        stdout.contains("headless") || stdout.contains("execute"),
        "man output missing option docs"
    );
    // clap_mangen leaves hidden flags out, and these two are listed.
    for flag in [r"\-\-completions", r"\-\-man"] {
        assert!(stdout.contains(flag), "man page missing {flag}:\n{stdout}");
    }
    // roff would reflow the `--help` banner into garble.
    assert!(!stdout.contains('█'), "banner in the man page:\n{stdout}");
    // NAME holds the sentence too, so look in DESCRIPTION itself.
    let description = stdout
        .split(".SH DESCRIPTION")
        .nth(1)
        .and_then(|rest| rest.split(".SH ").next())
        .expect("no DESCRIPTION section");
    let about = env!("CARGO_PKG_DESCRIPTION").replace('-', r"\-");
    assert!(
        description.contains(&about),
        "DESCRIPTION missing the about sentence:\n{description}"
    );
}

#[test]
fn json_format_emits_real_null_for_sql_null() {
    let (_dir, url) = db_url("nulls");
    let out = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            "SELECT NULL AS n, 'NULL' AS text_null, '' AS empty;",
            "--format",
            "json",
        ])
        .output()
        .expect("spawn sqeel");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout not JSON");
    assert!(v[0]["n"].is_null(), "SQL NULL must be JSON null: {v}");
    assert_eq!(
        v[0]["text_null"], "NULL",
        "literal 'NULL' text must stay a string: {v}"
    );
    assert_eq!(v[0]["empty"], "", "empty string must stay a string: {v}");
}

#[test]
fn control_chars_in_cells_do_not_reach_stdout() {
    let (_dir, url) = db_url("esc");
    // A cell containing a raw OSC 52 clipboard-write sequence
    // (char(27) = ESC) must not inject into the terminal — the table
    // formatter replaces control chars with Control Pictures.
    let seed = "CREATE TABLE t (v TEXT); \
                INSERT INTO t VALUES (char(27)||']52;c;TUlTQ0g='||char(27)||'\\');";
    let out = sandboxed()
        .args(["--url", &url, "-e", seed, "-e", "SELECT v FROM t;"])
        .output()
        .expect("spawn sqeel");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = out.stdout;
    assert!(
        !stdout.contains(&0x1b),
        "raw ESC byte must not reach stdout: {stdout:?}"
    );
    let text = String::from_utf8_lossy(&stdout);
    assert!(
        text.contains('\u{241b}'),
        "ESC should render as the ␛ Control Picture: {text}"
    );
}

#[test]
fn control_chars_in_column_names_do_not_reach_stdout() {
    let (_dir, url) = db_url("esc_hdr");
    // A column NAME carrying a raw ESC byte (server-controlled schema, e.g.
    // a hostile view definition) must not inject into the terminal — the
    // same guarantee the cell path gives
    // (control_chars_in_cells_do_not_reach_stdout), applied to the header
    // row in both the table and CSV formatters.
    let evil = "\x1b]0;hi\x1b";
    let seed = sandboxed()
        .args([
            "--url",
            &url,
            "-e",
            &format!("CREATE TABLE t (\"{evil}\" TEXT); INSERT INTO t VALUES ('v');"),
        ])
        .output()
        .expect("spawn sqeel");
    assert!(
        seed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&seed.stderr)
    );
    for format in ["table", "csv"] {
        let out = sandboxed()
            .args([
                "--url",
                &url,
                "-e",
                &format!("SELECT \"{evil}\" FROM t;"),
                "--format",
                format,
            ])
            .output()
            .expect("spawn sqeel");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = out.stdout;
        assert!(
            !stdout.contains(&0x1b),
            "{format}: raw ESC byte must not reach stdout: {stdout:?}"
        );
        let text = String::from_utf8_lossy(&stdout);
        assert!(
            text.contains('\u{241b}'),
            "{format}: ESC should render as the ␛ Control Picture: {text}"
        );
    }
}
