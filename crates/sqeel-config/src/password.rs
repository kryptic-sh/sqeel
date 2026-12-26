//! Connection passwords: in the URL, in the OS keyring, and masked for display.
//!
//! The keyring is whatever store the program registered with
//! [`keyring_core::set_default_store`]; with none, every keyring call fails and
//! passwords stay in the connection files.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool,
    AtomicU64,
    Ordering,
};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{
    Mutex,
    OnceLock,
};
use std::time::Duration;

/// Keyring service name for all sqeel credentials.
const KEYRING_SERVICE: &str = "sqeel";

/// How long one keyring call may take. A locked Secret Service waits for its
/// unlock prompt, and a prompt nobody sees is never answered.
const KEYRING_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a keyring call goes unanswered before the program is told that it
/// is waiting.
const KEYRING_NOTICE_AFTER: Duration = Duration::from_secs(1);

/// What a user is shown while a keyring call waits, perhaps on a prompt.
pub const KEYRING_WAITING: &str = "Waiting for the OS keyring…";

/// The bound on calls into the OS store, which have none of their own.
struct Gate {
    timeout_ms: AtomicU64,
    /// Set by the first call to time out: the store is still busy with it.
    unanswered: AtomicBool,
    /// Told of a call that is slow to answer.
    on_wait: Mutex<Option<fn()>>,
}

impl Gate {
    const fn new() -> Self {
        Self {
            timeout_ms: AtomicU64::new(KEYRING_TIMEOUT.as_millis() as u64),
            unanswered: AtomicBool::new(false),
            on_wait: Mutex::new(None),
        }
    }

    fn call<T: Send + 'static>(
        &self,
        call: impl FnOnce() -> keyring_core::Result<T> + Send + 'static,
    ) -> keyring_core::Result<T> {
        let unanswered = || {
            keyring_core::Error::NoStorageAccess(
                "no answer in time, perhaps to an unlock prompt".into(),
            )
        };
        if self.unanswered.load(Ordering::Relaxed) {
            return Err(unanswered());
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Nobody is left to tell once the caller has given up.
            let _ = sender.send(call());
        });
        let timeout = Duration::from_millis(self.timeout_ms.load(Ordering::Relaxed));
        let notice_after = KEYRING_NOTICE_AFTER.min(timeout);
        let answer = match receiver.recv_timeout(notice_after) {
            Err(RecvTimeoutError::Timeout) => {
                let on_wait = *self.on_wait.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(on_wait) = on_wait {
                    on_wait();
                }
                receiver.recv_timeout(timeout - notice_after)
            }
            answer => answer,
        };
        answer.unwrap_or_else(|_| {
            self.unanswered.store(true, Ordering::Relaxed);
            Err(unanswered())
        })
    }
}

#[cfg(not(test))]
static GATE: Gate = Gate::new();

// One per test thread, so a store one test leaves hanging is not another's.
#[cfg(test)]
thread_local! {
    static GATE: Gate = const { Gate::new() };
}

/// Run a call into the OS keyring on a thread of its own and give up on it
/// after a timeout, which counts as the call failing. No further call is made
/// in this process once one has timed out. A write that timed out can still
/// finish later, so its caller must not treat the password as moved. A call that
/// is slow to answer is reported to [`set_keyring_wait_hook`]'s function.
///
/// The caller must hold no lock other threads need: this blocks until the
/// store answers or the timeout passes.
pub fn keyring_call<T: Send + 'static>(
    call: impl FnOnce() -> keyring_core::Result<T> + Send + 'static,
) -> keyring_core::Result<T> {
    with_gate(|gate| gate.call(call))
}

fn with_gate<T>(f: impl FnOnce(&Gate) -> T) -> T {
    #[cfg(not(test))]
    {
        f(&GATE)
    }
    #[cfg(test)]
    {
        GATE.with(f)
    }
}

/// Set what is called when a keyring call is slow to answer, on the thread that
/// made the call; `None` for nothing.
pub fn set_keyring_wait_hook(hook: Option<fn()>) {
    with_gate(|gate| *gate.on_wait.lock().unwrap_or_else(|e| e.into_inner()) = hook);
}

/// Whether a store is registered. Without one no keyring call has to wait.
pub fn keyring_available() -> bool {
    keyring_core::get_default_store().is_some()
}

/// Shorten this test thread's keyring timeout.
#[cfg(test)]
pub(crate) fn set_keyring_timeout(timeout: Duration) {
    with_gate(|gate| {
        gate.timeout_ms
            .store(timeout.as_millis() as u64, Ordering::Relaxed)
    });
}

/// Why the program could register no store.
static NO_STORE_REASON: OnceLock<String> = OnceLock::new();

/// Record why no store could be registered, to be told with every keyring
/// failure that follows from it.
pub fn set_keyring_unavailable(reason: impl Into<String>) {
    // The first reason stands.
    let _ = NO_STORE_REASON.set(reason.into());
}

/// Where [`save_connection`](crate::save_connection) put a connection's
/// password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordStorage {
    /// Neither the call nor the URL gave one.
    NoPassword,
    /// In the OS keyring, and read back from it; the connection file holds none.
    Keyring,
    /// In the URL in the connection file at `path`, as plain text, because the
    /// keyring could not take it; `reason` says why.
    File { path: PathBuf, reason: String },
}

/// SQLite and DuckDB URLs name files and have no password.
fn takes_password(url: &url::Url) -> bool {
    !matches!(url.scheme(), "sqlite" | "duckdb")
}

/// Whether loading `url` asks the keyring for its password.
pub fn url_names_user(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| takes_password(&u) && !u.username().is_empty())
}

/// Split the password out of a URL, returning `(url_without_password, password)`.
///
/// Returns `(original_url, None)` when the URL has no password to move: none
/// inline, a URL that cannot be parsed, a file URL, or a password that is not
/// UTF-8 once decoded. The password is percent-*decoded*, the form the keyring
/// stores and [`url_with_password`] takes.
pub fn split_url_password(raw: &str) -> (String, Option<String>) {
    let unchanged = || (raw.to_string(), None);
    let Ok(mut parsed) = url::Url::parse(raw) else {
        return unchanged();
    };
    if !takes_password(&parsed) {
        return unchanged();
    }
    let Some(password) = parsed
        .password()
        .filter(|p| !p.is_empty())
        .and_then(|p| percent_encoding::percent_decode_str(p).decode_utf8().ok())
        .map(Cow::into_owned)
    else {
        return unchanged();
    };
    if parsed.set_password(None).is_err() {
        return unchanged();
    }
    (parsed.to_string(), Some(password))
}

/// `url` with `password` in its userinfo, or `None` where the URL has no place
/// for one: it cannot be parsed, has no host, or names a file.
pub fn url_with_password(url: &str, password: &str) -> Option<String> {
    let mut parsed = url::Url::parse(url).ok()?;
    if !takes_password(&parsed) {
        return None;
    }
    // `set_password` leaves `%` alone, so a literal one would be decoded as an
    // escape on the way back.
    parsed
        .set_password(Some(&password.replace('%', "%25")))
        .ok()?;
    Some(parsed.to_string())
}

/// `url` with its passwords replaced by `***`, for showing to a user.
///
/// A URL with nothing to hide is returned as written: rewriting it through the
/// `url` crate can alter opaque SQLite paths.
pub fn mask_url_password(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        // A URL too broken to parse may still carry a password before an `@`.
        return if url.contains('@') {
            "***".to_string()
        } else {
            mask_query_password(url)
        };
    };
    let mut masked = url.to_string();
    if let Some(password) = parsed.password().filter(|p| !p.is_empty()) {
        masked = url.replacen(&format!(":{password}@"), ":***@", 1);
        if masked == url {
            // The text spells the password differently from the parser (a raw
            // space, say), so rebuild the URL.
            let mut rebuilt = parsed.clone();
            masked = match rebuilt.set_password(Some("***")) {
                Ok(()) => rebuilt.to_string(),
                Err(()) => "***".to_string(),
            };
        }
    }
    mask_query_password(&masked)
}

/// `name` as a connection may be shown and stored. A connection opened by URL
/// is named after it, so a name that is a URL has its passwords masked; any
/// other is returned as written.
pub fn mask_connection_name(name: &str) -> String {
    if name.contains("://") {
        mask_url_password(name)
    } else {
        name.to_string()
    }
}

/// Mask a `?password=` parameter, which the drivers accept too.
fn mask_query_password(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let pairs: Vec<&str> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) if key.eq_ignore_ascii_case("password") => "password=***",
            _ => pair,
        })
        .collect();
    format!("{base}?{}", pairs.join("&"))
}

/// [`keyring_call`] on sqeel's entry for the connection `name`.
fn on_entry<T: Send + 'static>(
    name: &str,
    call: impl FnOnce(keyring_core::Entry) -> keyring_core::Result<T> + Send + 'static,
) -> keyring_core::Result<T> {
    let name = name.to_string();
    keyring_call(move || call(keyring_core::Entry::new(KEYRING_SERVICE, &name)?))
}

/// Why a keyring call failed, for the user. Only the `Display` form of the
/// error is used: its `Debug` form can carry the stored bytes.
fn reason(error: keyring_core::Error) -> String {
    match error {
        keyring_core::Error::NoDefaultStore => match NO_STORE_REASON.get() {
            Some(why) => format!("no OS keyring is available ({why})"),
            None => "no OS keyring is available".to_string(),
        },
        error => error.to_string(),
    }
}

/// Put `password` in the keyring under `name` and read it back. `url` is the
/// connection's URL without the password; `Err` says why the caller must keep
/// the password in the file.
pub(crate) fn store_in_keyring(name: &str, url: &str, password: &str) -> Result<(), String> {
    if !url_names_user(url) {
        return Err("the URL names no user, so sqeel would not look it up".to_string());
    }
    let value = password.to_string();
    // One thread for both: the Windows store does not order calls made from
    // different threads, so a read on a new one can miss the write.
    let read = on_entry(name, move |e| {
        e.set_password(&value)?;
        Ok(e.get_password())
    })
    .map_err(reason)?;
    match read {
        Ok(read) if read == password => Ok(()),
        Ok(_) => Err("the OS keyring gave back a different value".to_string()),
        Err(e) => Err(format!("it could not be read back: {}", reason(e))),
    }
}

/// The password the keyring holds for `name`, `None` when it holds none;
/// `Err` says why it could not be asked.
pub fn keyring_password(name: &str) -> Result<Option<String>, String> {
    match on_entry(name, |e| e.get_password()) {
        Ok(password) => Ok(Some(password)),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(e) => Err(reason(e)),
    }
}

/// Remove the keyring entry for `name`; having none is not an error.
pub fn delete_keyring_entry(name: &str) -> anyhow::Result<()> {
    match on_entry(name, |e| e.delete_credential()) {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow::anyhow!(
            "the keyring entry for `{name}` could not be removed, so it may still hold a password: {}",
            reason(e)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_that_is_a_url_is_masked() {
        assert_eq!(mask_connection_name("me@prod"), "me@prod");
        assert_eq!(
            mask_connection_name("postgres://u:s3cret@h/db"),
            "postgres://u:***@h/db"
        );
    }

    #[test]
    fn a_password_survives_the_trip_into_a_url_and_back() {
        for password in ["p@ss", "a%41b", "100%", "s p:a/c?e#", "ünï"] {
            let url = url_with_password("postgres://alice@dbhost/db", password).unwrap();
            assert_eq!(
                split_url_password(&url),
                (
                    "postgres://alice@dbhost/db".to_string(),
                    Some(password.to_string())
                ),
            );
        }
    }

    #[test]
    fn a_url_without_a_host_or_naming_a_file_takes_no_password() {
        for url in [
            "sqlite::memory:",
            "sqlite://data.db",
            "duckdb:/tmp/a.duckdb",
            "postgres:///db",
            "not a url",
        ] {
            assert_eq!(url_with_password(url, "secret"), None, "{url}");
        }
    }

    #[test]
    fn masking_hides_every_spelling_of_a_password() {
        for url in [
            "postgres://u:hunter2@h/db",
            "postgres://u:hunter2 x@h/db",
            "postgres://u@h/db?password=hunter2&sslmode=require",
            "postgres://u:hunter2@h:notaport/db",
            "postgres://h:notaport/db?password=hunter2",
            "not a url?user=u&password=hunter2",
        ] {
            let masked = mask_url_password(url);
            assert!(!masked.contains("hunter2"), "{masked}");
        }
    }
}
