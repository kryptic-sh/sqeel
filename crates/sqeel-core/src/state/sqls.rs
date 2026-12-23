//! Giving a connection to the `sqls` language server.

use std::path::PathBuf;

use super::AppState;
use crate::config::TlsConfig;

/// Why the running `sqls` is to be stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlsStop {
    /// It may not stay on the connection it was given: that one is edited or
    /// gone, or the one now in use cannot be given to it.
    Closed,
    /// It cannot check the server as the connection asks, which the user is
    /// told in these words.
    Refused(String),
}

impl AppState {
    /// Write the `sqls` config for the connection to `url` under `tls`, and
    /// queue it as [`Self::queue_sqls`] does.
    pub fn hand_to_sqls(&mut self, url: &str, tls: Option<&TlsConfig>) {
        if let Some(stale) = self.queue_sqls(crate::lsp::write_sqls_config(url, tls)) {
            // It can hold a password; a file left behind cannot be acted on.
            let _ = std::fs::remove_file(stale);
        }
    }

    /// Queue a restart of the `sqls` language server on `config`, which
    /// [`crate::lsp::write_sqls_config`] made of the connection now in use.
    /// Where it made none, `sqls` is stopped instead: it may not stay on the
    /// last connection.
    ///
    /// Does no file I/O. A config this drops from the queue is returned for
    /// the caller to delete, as it can hold a password.
    #[must_use]
    pub fn queue_sqls(&mut self, config: anyhow::Result<PathBuf>) -> Option<PathBuf> {
        match config {
            Ok(config) => {
                self.pending_sqls_stop = None;
                self.pending_sqls_config.replace(config)
            }
            Err(e) if e.is::<crate::lsp::CaFileRefused>() => {
                self.stop_sqls(SqlsStop::Refused(e.to_string()))
            }
            // `sqls` has no use for the connection, as with DuckDB.
            Err(_) => self.stop_sqls(SqlsStop::Closed),
        }
    }

    /// Queue a stop of `sqls`. A restart still queued is dropped, and its
    /// config returned as by [`Self::queue_sqls`].
    #[must_use]
    pub(super) fn stop_sqls(&mut self, why: SqlsStop) -> Option<PathBuf> {
        self.pending_sqls_stop = Some(why);
        self.pending_sqls_config.take()
    }
}
