//! What a handshake dials: a saved connection by name, or a URL from the
//! command line.

use super::{
    AppState,
    mask_db_url_password,
};
use crate::config::{
    ConnectionConfig,
    TlsConfig,
    TlsVerifyMode,
};

/// A handshake to make, or to make again. The URL and `[tls]` table of a saved
/// connection are read when it is dialled, so an edit applies and a deleted
/// connection is not dialled.
#[derive(Clone, PartialEq, Eq)]
pub enum ConnectTarget {
    /// A saved connection, by name.
    Saved(String),
    /// A URL from the command line, under the `[tls]` table of the saved
    /// connection `tls_of`, where one goes to it.
    Url { url: String, tls_of: Option<String> },
}

/// The URL can hold a password, so it is masked.
impl std::fmt::Debug for ConnectTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saved(name) => f.debug_tuple("Saved").field(name).finish(),
            Self::Url { url, tls_of } => f
                .debug_struct("Url")
                .field("url", &mask_db_url_password(url))
                .field("tls_of", tls_of)
                .finish(),
        }
    }
}

/// What [`ConnectTarget::dial`] found.
#[derive(Clone, PartialEq, Eq)]
pub struct Dial {
    /// The name the connection goes by: the saved one, else the URL with its
    /// passwords masked. It reaches the screen, the session file, the history
    /// and the results directory.
    pub name: String,
    pub url: String,
    pub tls: Option<TlsConfig>,
    /// The saved connection `tls` was read from, or would be.
    pub tls_of: Option<String>,
}

impl ConnectTarget {
    /// The target for a `url` of the command line, with the connection `name`
    /// if one was given there.
    pub fn for_url(conns: &[ConnectionConfig], name: Option<&str>, url: &str) -> Self {
        Self::Url {
            url: url.to_string(),
            tls_of: saved_for(conns, name, url).map(|c| c.name.clone()),
        }
    }

    /// How the target is named on screen.
    pub fn label(&self) -> String {
        match self {
            Self::Saved(name) => name.clone(),
            Self::Url { url, .. } => mask_db_url_password(url),
        }
    }

    /// What to dial now, going by the saved connections `conns`.
    ///
    /// # Errors
    ///
    /// A message for the user where the connection the target names is gone.
    pub fn dial(&self, conns: &[ConnectionConfig]) -> Result<Dial, String> {
        let named = |name: &str| {
            conns
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| format!("Connection `{name}` is gone: choose another one"))
        };
        Ok(match self {
            Self::Saved(name) => {
                let conn = named(name)?;
                Dial {
                    name: conn.name.clone(),
                    url: conn.url.clone(),
                    tls: conn.tls.clone(),
                    tls_of: Some(conn.name.clone()),
                }
            }
            Self::Url { url, tls_of } => {
                let table_of = match tls_of {
                    Some(name) => Some(named(name)?),
                    None => saved_for(conns, None, url),
                };
                Dial {
                    name: table_of
                        .filter(|c| c.url == *url)
                        .map_or_else(|| mask_db_url_password(url), |c| c.name.clone()),
                    url: url.clone(),
                    tls: table_of.and_then(|c| c.tls.clone()),
                    tls_of: table_of.map(|c| c.name.clone()),
                }
            }
        })
    }
}

/// The saved connection whose `[tls]` table a connection to `url` takes: the
/// one called `name`, else one that goes to the same database. Of several, the
/// one that checks the server most.
pub fn saved_for<'a>(
    conns: &'a [ConnectionConfig],
    name: Option<&str>,
    url: &str,
) -> Option<&'a ConnectionConfig> {
    conns
        .iter()
        .find(|c| Some(c.name.as_str()) == name)
        .or_else(|| {
            conns
                .iter()
                .filter(|c| crate::tls::same_database(&c.url, url))
                .max_by_key(|c| match &c.tls {
                    None => 0,
                    Some(tls) if tls.verify_mode == Some(TlsVerifyMode::Skip) => 1,
                    Some(_) => 2,
                })
        })
}

impl AppState {
    /// Queue `target` again where it no longer dials what `dialled` did, as
    /// after an edit made while the handshake ran. Returns whether it did not.
    pub fn requeue_if_changed(&mut self, target: &ConnectTarget, dialled: &Dial) -> bool {
        if target
            .dial(&self.available_connections)
            .is_ok_and(|now| now == *dialled)
        {
            return false;
        }
        // A later choice of the user's wins.
        self.pending_reconnect.get_or_insert_with(|| target.clone());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(name: &str, url: &str, verify_mode: Option<TlsVerifyMode>) -> ConnectionConfig {
        ConnectionConfig {
            name: name.into(),
            url: url.into(),
            tls: verify_mode.map(|mode| TlsConfig {
                verify_mode: Some(mode),
                ..TlsConfig::default()
            }),
        }
    }

    fn mode(conns: &[ConnectionConfig], name: Option<&str>, url: &str) -> Option<TlsVerifyMode> {
        saved_for(conns, name, url)?
            .tls
            .as_ref()
            .and_then(|tls| tls.verify_mode)
    }

    #[test]
    fn of_two_connections_to_one_database_the_stricter_tls_applies() {
        let url = "postgres://u@h/db";
        let conns = [
            conn("unchecked", url, Some(TlsVerifyMode::Skip)),
            conn("checked", url, Some(TlsVerifyMode::Full)),
        ];

        assert_eq!(mode(&conns, None, url), Some(TlsVerifyMode::Full));
        assert_eq!(
            mode(&conns, Some("unchecked"), url),
            Some(TlsVerifyMode::Skip)
        );
    }

    #[test]
    fn a_table_follows_a_url_written_another_way() {
        let conns = [conn(
            "prod",
            "postgres://u@db.example/shop",
            Some(TlsVerifyMode::Full),
        )];
        let full = Some(TlsVerifyMode::Full);

        for url in [
            "postgresql://u@db.example/shop",
            "postgres://u@DB.example:5432/shop",
            "postgres://u:s3cret@db.example/shop?sslmode=require",
        ] {
            assert_eq!(mode(&conns, None, url), full, "{url}");
        }
        for url in [
            "postgres://u@db.example:5433/shop",
            "postgres://u@db.example/other",
            "postgres://v@db.example/shop",
            "mysql://u@db.example:5432/shop",
        ] {
            assert_eq!(mode(&conns, None, url), None, "{url}");
        }
        assert_eq!(mode(&conns, Some("prod"), "postgres://else/db"), full);
    }

    #[test]
    fn a_target_is_read_from_the_connections_when_it_is_dialled() {
        let mut conns = vec![conn("prod", "postgres://u@old/db", None)];
        let target = ConnectTarget::Saved("prod".into());
        let by_url = ConnectTarget::for_url(&conns, None, "postgres://u@old/db");

        conns[0] = conn("prod", "postgres://u@new/db", Some(TlsVerifyMode::Full));
        let dial = target.dial(&conns).expect("still there");
        assert_eq!(dial.url, "postgres://u@new/db");
        assert_eq!(dial.tls, conns[0].tls);
        // A URL of the command line stays, under that connection's table.
        let dial = by_url.dial(&conns).expect("still there");
        assert_eq!(dial.url, "postgres://u@old/db");
        assert_eq!(dial.tls, conns[0].tls);

        conns.clear();
        for target in [target, by_url] {
            let message = target.dial(&conns).err().expect("gone");
            assert!(message.contains("`prod` is gone"), "{message}");
        }
    }

    #[test]
    fn a_connection_edited_during_its_handshake_is_dialled_again() {
        let state = AppState::new();
        let mut s = state.lock().unwrap();
        s.available_connections = vec![conn("prod", "postgres://u@h/db", None)];
        let target = ConnectTarget::Saved("prod".into());
        let dialled = target.dial(&s.available_connections).expect("there");

        assert!(!s.requeue_if_changed(&target, &dialled));
        assert_eq!(s.pending_reconnect, None);

        s.available_connections[0] = conn("prod", "postgres://u@h/db", Some(TlsVerifyMode::Full));
        assert!(s.requeue_if_changed(&target, &dialled));
        assert_eq!(s.pending_reconnect, Some(target));
    }
}
