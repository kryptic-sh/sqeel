//! Writing the connection form and the switcher's delete to disk and keyring.
//!
//! A keyring call can take as long as an unlock prompt, so each operation is
//! cut in three: take what it needs from the state, do the work with the state
//! unlocked, then apply the result.

use std::sync::Mutex;

use super::{
    AppState,
    ConnectTarget,
    SqlsStop,
    url_has_plaintext_password,
    validate_connection_url,
};
use crate::config::{
    ConnectionConfig,
    PasswordStorage,
    TlsConfig,
};

/// What the add/edit form asks to have written.
struct ConnectionSave {
    name: String,
    url: String,
    password: String,
    tls: Option<TlsConfig>,
    /// The connection being edited; `None` when adding.
    original: Option<String>,
    /// The names the state knows, to refuse one that is taken.
    names: Vec<String>,
    /// An edit that takes the saved password out, rather than one made while
    /// the keyring could not be read.
    cleared: bool,
}

/// What was written, for the state to catch up with.
struct ConnectionSaved {
    name: String,
    /// The URL as `load_connections` would read it back, password included.
    url: String,
    tls: Option<TlsConfig>,
    original: Option<String>,
    notice: Option<String>,
}

impl ConnectionSave {
    fn write(self) -> anyhow::Result<ConnectionSaved> {
        let ConnectionSave {
            name,
            url,
            password,
            tls,
            original,
            names,
            cleared,
        } = self;
        let same_name_edit = original.as_deref() == Some(name.as_str());
        // Adding or renaming must not land on another connection's file and
        // keyring entry, on disk or listed, whatever the case.
        if !same_name_edit {
            let wanted = name.to_lowercase();
            let taken = crate::config::connection_names()?
                .into_iter()
                .chain(names)
                .any(|n| Some(&n) != original.as_ref() && n.to_lowercase() == wanted);
            if taken {
                anyhow::bail!("Another connection already has that name");
            }
        }
        let password_opt = if password.is_empty() {
            cleared.then_some("")
        } else {
            Some(password.as_str())
        };
        // `save_connection` validates the name and does the disk and keyring
        // writes. A rename removes the old connection only after that, so a bad
        // name or a failed write leaves the original in place.
        let (storage, warning) = match original.as_deref() {
            Some(original) if original != name => {
                crate::config::rename_connection(original, &name, &url, password_opt, tls.as_ref())?
            }
            _ => (
                crate::config::save_connection(&name, &url, password_opt, tls.as_ref())?,
                None,
            ),
        };
        let mut notices: Vec<String> = warning.into_iter().collect();
        match storage {
            PasswordStorage::Keyring => {
                notices.push(format!("Password for `{name}` saved in the OS keyring"));
            }
            PasswordStorage::File { path, reason } => notices.push(format!(
                "⚠ Password for `{name}` saved as plain text in {}: {reason}",
                path.display()
            )),
            // A leftover entry under this name would be put into this URL,
            // perhaps another server's.
            PasswordStorage::NoPassword if cleared || !same_name_edit => {
                if let Err(e) = crate::config::delete_keyring_entry(&name)
                    && crate::config::url_names_user(&url)
                {
                    notices.push(format!("⚠ {e}. A password left there would be used again"));
                }
            }
            // This edit never saw the saved password, as when the keyring was
            // locked at start, so the entry stays and the next start puts it
            // into this URL.
            PasswordStorage::NoPassword => {
                if crate::config::url_names_user(&url) {
                    match crate::config::keyring_password(&name) {
                        Ok(None) => {}
                        Ok(Some(_)) => notices.push(format!(
                            "⚠ The password saved for `{name}` still applies and is sent to this URL"
                        )),
                        Err(reason) => notices.push(format!(
                            "⚠ Any password saved for `{name}` still applies and is sent to this URL: {reason}"
                        )),
                    }
                }
            }
        }
        let url = password_opt
            .and_then(|p| crate::config::url_with_password(&url, p))
            .unwrap_or(url);
        Ok(ConnectionSaved {
            name,
            url,
            tls,
            original,
            notice: (!notices.is_empty()).then(|| notices.join(". ")),
        })
    }
}

impl AppState {
    fn prepare_connection_save(&self) -> anyhow::Result<ConnectionSave> {
        let name = self.add_connection_name.trim().to_string();
        let url = self.add_connection_url.trim().to_string();
        // Not trimmed: spaces can be part of a password.
        let password = self.add_connection_password.clone();
        if name.is_empty() || url.is_empty() {
            anyhow::bail!("Name and URL are required");
        }
        if let Err(reason) = validate_connection_url(&url) {
            anyhow::bail!("Bad URL: {reason}");
        }
        let tls = self.build_tls_config(&url);
        let original = self.edit_connection_original_name.clone();
        let cleared = password.is_empty()
            && !url_has_plaintext_password(&url)
            && self
                .available_connections
                .iter()
                .any(|c| Some(&c.name) == original.as_ref() && url_has_plaintext_password(&c.url));
        Ok(ConnectionSave {
            name,
            url,
            password,
            tls,
            original,
            names: self
                .available_connections
                .iter()
                .map(|c| c.name.clone())
                .collect(),
            cleared,
        })
    }

    fn apply_connection_save(&mut self, saved: ConnectionSaved) {
        let ConnectionSaved {
            name,
            url,
            tls,
            original,
            notice,
        } = saved;
        self.notice = notice;
        let is_edit = original.is_some();
        // A rename or another URL or table: the live pool is the old one's.
        let outdated = original.clone().filter(|original| {
            self.available_connections
                .iter()
                .any(|c| c.name == *original && (c.name != name || c.url != url || c.tls != tls))
        });
        if let Some(original) = original {
            if let Some(entry) = self
                .available_connections
                .iter_mut()
                .find(|c| c.name == original)
            {
                entry.name = name.clone();
                entry.url = url;
                entry.tls = tls;
            }
        } else {
            self.available_connections.push(ConnectionConfig {
                name: name.clone(),
                url,
                tls,
            });
        }
        if outdated.is_some_and(|original| self.close_connection(&original)) {
            self.add_notice(format!(
                "Select `{name}` again to connect with its new settings"
            ));
        }
        self.show_add_connection = false;
        self.edit_connection_original_name = None;
        self.add_connection_password.clear();
        self.add_connection_password_cursor = 0;
        // First-run / no-active-connection auto-connect: when the
        // user just created a new connection and isn't already
        // attached to anything, kick off the handshake so they
        // don't have to round-trip through the switcher. The
        // watcher loop picks up `pending_reconnect` on its next
        // tick. No-op when editing or when a connection is
        // already live, since stomping on the active session
        // would be surprising.
        if !is_edit && self.active_connection.is_none() && !self.schema_connecting {
            self.schema_connect_error = None;
            self.schema_connect_error_kind = None;
            self.show_connect_error_popup = false;
            self.schema_connecting = true;
            self.set_status(format!("Connecting to {name}…"));
            self.pending_reconnect = Some(ConnectTarget::Saved(name));
        }
    }

    /// Validate, persist, and register the connection. Handles both add and
    /// edit. This asks the keyring while `self` is borrowed: where the state is
    /// shared, use [`Self::save_new_connection_unlocked`].
    pub fn save_new_connection(&mut self) -> anyhow::Result<()> {
        let saved = self.prepare_connection_save()?.write()?;
        self.apply_connection_save(saved);
        Ok(())
    }

    /// [`Self::save_new_connection`], holding no lock on `state` while the
    /// files are written and the keyring asked.
    pub fn save_new_connection_unlocked(state: &Mutex<Self>) -> anyhow::Result<()> {
        let save = state.lock().unwrap().prepare_connection_save()?;
        let saved = save.write()?;
        state.lock().unwrap().apply_connection_save(saved);
        Ok(())
    }

    /// The first press on a connection arms its delete and puts a confirmation
    /// on the message line; the second returns the name to delete.
    fn arm_or_take_delete(&mut self) -> Option<String> {
        let name = self
            .available_connections
            .get(self.connection_switcher_cursor)?
            .name
            .clone();
        if self.connection_delete_armed.as_deref() == Some(name.as_str()) {
            return Some(name);
        }
        self.connection_delete_armed = Some(name.clone());
        self.set_status(format!(
            "Delete `{name}`? d/Enter to confirm, any other key cancels."
        ));
        None
    }

    fn apply_connection_delete(&mut self, name: &str, warning: Option<String>) {
        self.available_connections.retain(|c| c.name != name);
        let max = self.available_connections.len().saturating_sub(1);
        self.connection_switcher_cursor = self.connection_switcher_cursor.min(max);
        self.connection_delete_armed = None;
        self.clear_status();
        self.notice = warning;
        if self.close_connection(name) {
            self.add_notice(format!("Disconnected from `{name}`"));
        }
    }

    /// Let go of the live connections dialled with the settings of `name`,
    /// which is edited or gone: their pools are closed, so that nothing more
    /// goes over them. Returns whether there was one.
    fn close_connection(&mut self, name: &str) -> bool {
        let closed: Vec<String> = self
            .connection_registry
            .iter()
            .filter(|(key, handles)| *key == name || handles.tls_of.as_deref() == Some(name))
            .map(|(key, _)| key.clone())
            .collect();
        self.schema_snapshots.remove(name);
        for key in &closed {
            self.schema_snapshots.remove(key);
            let handles = self.connection_registry.remove(key);
            if let Some(conn) = handles.and_then(|handles| handles.conn) {
                conn.close();
            }
            if self.active_connection.as_deref() == Some(key.as_str()) {
                self.query_tx = None;
                self.schema_load_tx = None;
                self.schema_loads_inflight.clear();
                self.schema_nodes.clear();
                self.databases_loaded_at = None;
                self.mark_schema_cache_dirty();
                if let Some(stale) = self.stop_sqls(SqlsStop::Closed) {
                    // It can hold a password; a file left behind cannot be
                    // acted on.
                    let _ = std::fs::remove_file(stale);
                }
            }
        }
        !closed.is_empty()
    }

    /// Two-step delete entry point. First `d` arms the delete on the
    /// highlighted connection. Second `d` (called while armed for the same
    /// name) commits the delete. Movement / Esc / opening another modal
    /// disarms (see `disarm_connection_delete`). This asks the keyring while
    /// `self` is borrowed: where the state is shared, use
    /// [`Self::delete_selected_connection_unlocked`].
    pub fn delete_selected_connection(&mut self) -> anyhow::Result<()> {
        if let Some(name) = self.arm_or_take_delete() {
            let warning = crate::config::delete_connection(&name)?;
            self.apply_connection_delete(&name, warning);
        }
        Ok(())
    }

    /// [`Self::delete_selected_connection`], holding no lock on `state` while
    /// the file is removed and the keyring asked.
    pub fn delete_selected_connection_unlocked(state: &Mutex<Self>) -> anyhow::Result<()> {
        let armed = state.lock().unwrap().arm_or_take_delete();
        let Some(name) = armed else {
            return Ok(());
        };
        let warning = crate::config::delete_connection(&name)?;
        state
            .lock()
            .unwrap()
            .apply_connection_delete(&name, warning);
        Ok(())
    }
}
