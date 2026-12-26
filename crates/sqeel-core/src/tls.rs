//! The TLS a connection asks for: the parameters of its URL joined with its
//! `[tls]` table. The database pools and the `sqls` config both take it from
//! here.
//!
//! sqlx is built with `tls-rustls-ring`, so a certificate is checked against
//! the Mozilla roots compiled in (`webpki-roots`) and the CA file, never the
//! operating system's store.

use std::path::{
    Path,
    PathBuf,
};
use std::str::FromStr;

use crate::db::{
    ConnectError,
    ConnectErrorKind,
};
use sqeel_config::{
    TlsConfig,
    TlsVerifyMode,
    split_url_password,
};
use sqlx::mysql::{
    MySqlConnectOptions,
    MySqlSslMode,
};
use sqlx::postgres::{
    PgConnectOptions,
    PgSslMode,
};

/// What to do about a refused certificate, put after the driver's own words.
pub(crate) const REFUSED_CERTIFICATE_HINT: &str = "The certificate must chain to a public root or \
     to ca_cert (sslrootcert or ssl-ca in a URL) and name the URL's host; the system's own roots \
     are not read. For a private or self-signed certificate set ca_cert to the CA that signed it. \
     To connect encrypted without the check, set Verify: Skip (verify_mode = \"skip\") and take \
     any verify mode out of the URL and PGSSLMODE.";

/// What to do where TLS was asked of a server that has none.
pub(crate) const NO_SERVER_TLS_HINT: &str = "To connect without TLS, set Verify: Default with no \
     certificate paths (no [tls] table), and take any sslmode or ssl-mode out of the URL and \
     PGSSLMODE.";

/// The URL parameters that name a CA file, as sqlx reads them for each driver.
pub(crate) const PG_CA_PARAMS: &[&str] = &["sslrootcert", "ssl-root-cert", "ssl-ca"];
pub(crate) const MYSQL_CA_PARAMS: &[&str] = &["sslca", "ssl-ca"];
/// The URL parameters that name the client certificate and its key.
pub(crate) const CERT_PARAMS: &[&str] = &["sslcert", "ssl-cert"];
pub(crate) const KEY_PARAMS: &[&str] = &["sslkey", "ssl-key"];

/// Options for a MySQL or MariaDB `url` under its `[tls]` table.
///
/// The table's `full`, which is also its default, verifies the certificate
/// chain and the host name. `skip` asks for encryption without a check, and
/// does not take away a check the URL asks for.
pub(crate) fn mysql_options(
    url: &str,
    tls: Option<&TlsConfig>,
) -> Result<MySqlConnectOptions, sqlx::Error> {
    let mut opts = MySqlConnectOptions::from_str(url)?;
    let Some(tls) = tls else {
        return Ok(opts);
    };
    let mode = match tls.verify_mode {
        Some(TlsVerifyMode::Skip) => match opts.get_ssl_mode() {
            asked @ (MySqlSslMode::VerifyCa | MySqlSslMode::VerifyIdentity) => asked,
            MySqlSslMode::Disabled | MySqlSslMode::Preferred | MySqlSslMode::Required => {
                MySqlSslMode::Required
            }
        },
        Some(TlsVerifyMode::Full) | None => MySqlSslMode::VerifyIdentity,
    };
    opts = opts.ssl_mode(mode);
    if let Some(ca) = &tls.ca_cert {
        opts = opts.ssl_ca(ca);
    }
    if let Some(cert) = &tls.client_cert {
        opts = opts.ssl_client_cert(cert);
    }
    if let Some(key) = &tls.client_key {
        opts = opts.ssl_client_key(key);
    }
    Ok(opts)
}

/// [`mysql_options`] for a PostgreSQL `url`.
pub(crate) fn pg_options(
    url: &str,
    tls: Option<&TlsConfig>,
) -> Result<PgConnectOptions, sqlx::Error> {
    let mut opts = PgConnectOptions::from_str(url)?;
    let Some(tls) = tls else {
        return Ok(opts);
    };
    let mode = match tls.verify_mode {
        Some(TlsVerifyMode::Skip) => match opts.get_ssl_mode() {
            asked @ (PgSslMode::VerifyCa | PgSslMode::VerifyFull) => asked,
            PgSslMode::Disable | PgSslMode::Allow | PgSslMode::Prefer | PgSslMode::Require => {
                PgSslMode::Require
            }
        },
        Some(TlsVerifyMode::Full) | None => PgSslMode::VerifyFull,
    };
    opts = opts.ssl_mode(mode);
    if let Some(ca) = &tls.ca_cert {
        opts = opts.ssl_root_cert(ca);
    }
    if let Some(cert) = &tls.client_cert {
        opts = opts.ssl_client_cert(cert);
    }
    if let Some(key) = &tls.client_key {
        opts = opts.ssl_client_key(key);
    }
    Ok(opts)
}

/// A certificate or key file of a connection, as the drivers choose it: the
/// table's, else the last of the URL's parameters named in `keys`.
pub(crate) fn certificate_file(
    table: Option<&Path>,
    url: &url::Url,
    keys: &[&str],
) -> Option<String> {
    table
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|| {
            url.query_pairs()
                .filter(|(key, _)| keys.contains(&key.as_ref()))
                .map(|(_, value)| value.into_owned())
                .last()
        })
}

/// The error of a failed handshake. sqlx reports a certificate or key file it
/// cannot read as a bare I/O error, so that one is named here.
pub(crate) fn connect_error(
    error: sqlx::Error,
    url: &str,
    tls: Option<&TlsConfig>,
) -> ConnectError {
    use std::io::ErrorKind as K;
    if let sqlx::Error::Io(io) = &error
        && matches!(
            io.kind(),
            K::NotFound | K::PermissionDenied | K::IsADirectory
        )
        && let Some((file, cause)) = unreadable_file(url, tls)
    {
        return ConnectError {
            kind: ConnectErrorKind::Tls,
            detail: format!("cannot read the certificate or key file {file}: {cause}"),
        };
    }
    error.into()
}

/// The first certificate or key file of a connection that cannot be read.
fn unreadable_file(url: &str, tls: Option<&TlsConfig>) -> Option<(String, std::io::Error)> {
    let url = url::Url::parse(url).ok()?;
    let ca_params = if url.scheme().starts_with("postgres") {
        PG_CA_PARAMS
    } else {
        MYSQL_CA_PARAMS
    };
    [
        (tls.and_then(|t| t.ca_cert.as_deref()), ca_params),
        (tls.and_then(|t| t.client_cert.as_deref()), CERT_PARAMS),
        (tls.and_then(|t| t.client_key.as_deref()), KEY_PARAMS),
    ]
    .into_iter()
    .filter_map(|(table, params)| certificate_file(table, &url, params))
    .find_map(|file| std::fs::read(&file).err().map(|cause| (file, cause)))
}

/// Where a server URL goes: driver, host, port, socket, user and database.
type Destination = (
    &'static str,
    String,
    u16,
    Option<PathBuf>,
    String,
    Option<String>,
);

/// `url` as its driver reads it, so that a scheme's other spelling and a
/// default port written out make no difference. `None` for a file database or
/// a URL the driver refuses.
fn destination(url: &str) -> Option<Destination> {
    let scheme = url.split(':').next()?;
    match scheme {
        "mysql" | "mariadb" => {
            let o = MySqlConnectOptions::from_str(url).ok()?;
            Some((
                "mysql",
                o.get_host().to_ascii_lowercase(),
                o.get_port(),
                o.get_socket().cloned(),
                o.get_username().to_string(),
                o.get_database().map(str::to_string),
            ))
        }
        "postgres" | "postgresql" => {
            let o = PgConnectOptions::from_str(url).ok()?;
            Some((
                "postgres",
                o.get_host().to_ascii_lowercase(),
                o.get_port(),
                o.get_socket().cloned(),
                o.get_username().to_string(),
                o.get_database().map(str::to_string),
            ))
        }
        _ => None,
    }
}

/// Whether two URLs go to one database as one user, whatever their passwords
/// and other parameters.
pub(crate) fn same_database(a: &str, b: &str) -> bool {
    match (destination(a), destination(b)) {
        (Some(a), Some(b)) => a == b,
        _ => split_url_password(a).0 == split_url_password(b).0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbConnection;
    use std::io::{
        Read as _,
        Write as _,
    };
    use std::net::{
        TcpListener,
        TcpStream,
    };

    /// The certificate of the test server: self-signed, not a CA, and its only
    /// name is `localhost`. The server needs no key for it, as the client
    /// refuses it before it gets to a signature.
    const CERT: &str = "\
-----BEGIN CERTIFICATE-----
MIIBMDCB46ADAgECAhRXIHk21OUwf/7jiRxEGnA95Leo5TAFBgMrZXAwFDESMBAG
A1UEAwwJbG9jYWxob3N0MCAXDTI2MTIyMzExMjIyNVoYDzIxMjYxMTI5MTEyMjI1
WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwKjAFBgMrZXADIQCIYMKRb7ku5lqtrYCd
W9n3kIAu8s8yb4TDKyMF34WBVaNFMEMwHQYDVR0OBBYEFG38zlUBrs8ea2qyTYDP
opT59ePPMBQGA1UdEQQNMAuCCWxvY2FsaG9zdDAMBgNVHRMBAf8EAjAAMAUGAytl
cANBAOcnshGE+p6BV27xKus+jiiT9rbFAfnT+EJqmI5mfgFwzMZFtKZrXEqZKhZe
sMSOo7spEDFWFYFxKivvgBWQCwg=
-----END CERTIFICATE-----
";

    /// The bytes of [`CERT`]: its base64 body, decoded.
    fn cert_der() -> Vec<u8> {
        let (mut der, mut acc, mut bits) = (Vec::new(), 0u32, 0);
        for c in CERT
            .lines()
            .filter(|line| !line.starts_with('-'))
            .flat_map(str::bytes)
        {
            let value = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => break,
            };
            acc = (acc << 6) | u32::from(value);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                der.push((acc >> bits) as u8);
            }
        }
        der
    }

    /// A length in the three bytes TLS gives it.
    fn u24(len: usize) -> [u8; 3] {
        let [_, a, b, c] = u32::try_from(len).unwrap().to_be_bytes();
        [a, b, c]
    }

    fn handshake_message(kind: u8, body: &[u8]) -> Vec<u8> {
        [&[kind][..], &u24(body.len()), body].concat()
    }

    /// A TLS 1.2 server's first flight, which carries the certificate in clear.
    fn server_flight() -> Vec<u8> {
        let cert = cert_der();
        // Version, random, no session, ECDHE-ECDSA-AES128-GCM-SHA256, no
        // compression, no extensions.
        let hello = [&[3u8, 3][..], &[0; 32], &[0, 0xc0, 0x2b, 0]].concat();
        let chain = [&u24(cert.len() + 3)[..], &u24(cert.len()), &cert].concat();
        // An x25519 share under an Ed25519 signature, neither of them real.
        let exchange = [&[3u8, 0, 0x1d, 32][..], &[9; 32], &[8, 7, 0, 64], &[0; 64]].concat();
        let messages = [
            handshake_message(2, &hello),
            handshake_message(11, &chain),
            handshake_message(12, &exchange),
            handshake_message(14, &[]),
        ]
        .concat();
        let len = u16::try_from(messages.len()).unwrap().to_be_bytes();
        [&[22, 3, 3][..], &len, &messages].concat()
    }

    /// A PostgreSQL server for one connection, on the returned loopback port:
    /// it refuses TLS, or offers it and presents [`CERT`].
    fn postgres_server(offers_tls: bool) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 8];
            socket.read_exact(&mut request).unwrap();
            if !offers_tls {
                socket.write_all(b"N").unwrap();
                return;
            }
            socket.write_all(b"S").unwrap();
            present_certificate(socket);
        });
        port
    }

    /// Answer a ClientHello with [`server_flight`]. A client that gives up
    /// first is let go.
    fn present_certificate(mut socket: TcpStream) {
        // The ClientHello, one record.
        let mut header = [0; 5];
        if socket.read_exact(&mut header).is_err() {
            return;
        }
        let mut hello = vec![0; usize::from(u16::from_be_bytes([header[3], header[4]]))];
        socket.read_exact(&mut hello).unwrap();
        socket.write_all(&server_flight()).unwrap();
        // Held open until the client has answered and gone.
        let _ = socket.read_to_end(&mut Vec::new());
    }

    /// A MySQL server for one connection, on the returned loopback port: it
    /// offers TLS and presents [`CERT`].
    fn mysql_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            // Protocol 10, version, thread id, 8 bytes of nonce and a filler.
            let mut greeting = [&[10][..], b"8.0.0\0", &[1, 0, 0, 0], &[7; 8], &[0]].concat();
            // MYSQL, PROTOCOL_41, SSL, SECURE_CONNECTION, then collation,
            // status, PLUGIN_AUTH, the nonce's length and the reserved bytes.
            greeting.extend([0x01, 0x8a, 45, 2, 0, 0x08, 0, 21]);
            greeting.extend([0; 10]);
            greeting.extend([7; 12]);
            greeting.extend(b"\0mysql_native_password\0");
            let [len, ..] = u32::try_from(greeting.len()).unwrap().to_le_bytes();
            socket.write_all(&[len, 0, 0, 0]).unwrap();
            socket.write_all(&greeting).unwrap();
            // The client's SSLRequest packet, then its ClientHello.
            let mut header = [0; 4];
            socket.read_exact(&mut header).unwrap();
            let mut request = vec![0; usize::from(header[0])];
            socket.read_exact(&mut request).unwrap();
            present_certificate(socket);
        });
        port
    }

    async fn refusal(url: &str, tls: Option<&TlsConfig>) -> ConnectError {
        DbConnection::connect(url, tls)
            .await
            .map(|_| ())
            .expect_err("the server must be refused")
    }

    fn table(verify_mode: Option<TlsVerifyMode>) -> TlsConfig {
        TlsConfig {
            verify_mode,
            ..TlsConfig::default()
        }
    }

    #[tokio::test]
    async fn full_without_a_ca_file_refuses_a_self_signed_certificate() {
        let port = postgres_server(true);
        let err = refusal(
            &format!("postgres://u:s3cret@127.0.0.1:{port}/db"),
            Some(&table(Some(TlsVerifyMode::Full))),
        )
        .await;

        assert_eq!(err.kind, ConnectErrorKind::Tls, "{err}");
        assert!(err.detail.contains("UnknownIssuer"), "{err}");
        assert!(err.detail.contains(REFUSED_CERTIFICATE_HINT), "{err}");
    }

    #[tokio::test]
    async fn full_checks_the_host_name_of_a_trusted_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        std::fs::write(&ca, CERT).unwrap();
        let tls = TlsConfig {
            ca_cert: Some(ca),
            ..table(Some(TlsVerifyMode::Full))
        };

        let port = postgres_server(true);
        let err = refusal(&format!("postgres://u@127.0.0.1:{port}/db"), Some(&tls)).await;

        assert_eq!(err.kind, ConnectErrorKind::Tls, "{err}");
        assert!(err.detail.contains("not valid for name"), "{err}");
    }

    #[tokio::test]
    async fn skip_keeps_the_check_a_url_asks_for() {
        let port = postgres_server(true);
        let err = refusal(
            &format!("postgres://u@127.0.0.1:{port}/db?sslmode=verify-full"),
            Some(&table(Some(TlsVerifyMode::Skip))),
        )
        .await;

        assert!(err.detail.contains("UnknownIssuer"), "{err}");
    }

    #[tokio::test]
    async fn a_mysql_server_with_a_self_signed_certificate_is_refused() {
        let port = mysql_server();
        let err = refusal(
            &format!("mysql://u:s3cret@127.0.0.1:{port}/db"),
            Some(&table(Some(TlsVerifyMode::Full))),
        )
        .await;

        assert_eq!(err.kind, ConnectErrorKind::Tls, "{err}");
        assert!(err.detail.contains("UnknownIssuer"), "{err}");
    }

    #[tokio::test]
    async fn a_ca_file_that_cannot_be_read_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let tls = TlsConfig {
            ca_cert: Some(dir.path().join("no-such-ca.pem")),
            ..table(Some(TlsVerifyMode::Full))
        };

        let port = postgres_server(true);
        let err = refusal(&format!("postgres://u@127.0.0.1:{port}/db"), Some(&tls)).await;

        assert_eq!(err.kind, ConnectErrorKind::Tls, "{err}");
        assert!(err.detail.contains("no-such-ca.pem"), "{err}");
    }

    #[tokio::test]
    async fn a_server_without_tls_is_refused_with_the_way_out() {
        let port = postgres_server(false);
        let err = refusal(
            &format!("postgres://u@127.0.0.1:{port}/db"),
            Some(&table(None)),
        )
        .await;

        assert_eq!(err.kind, ConnectErrorKind::Tls, "{err}");
        assert!(err.detail.contains(NO_SERVER_TLS_HINT), "{err}");
    }

    #[test]
    fn mysql_modes_join_the_url_and_the_table() {
        let mode = |url: &str, tls: Option<&TlsConfig>| {
            format!("{:?}", mysql_options(url, tls).unwrap().get_ssl_mode())
        };
        let url = "mysql://u@h/db";
        let full = table(Some(TlsVerifyMode::Full));
        let skip = table(Some(TlsVerifyMode::Skip));

        assert_eq!(mode(url, None), "Preferred");
        assert_eq!(mode(url, Some(&full)), "VerifyIdentity");
        assert_eq!(mode(url, Some(&table(None))), "VerifyIdentity");
        assert_eq!(mode(url, Some(&skip)), "Required");
        let disabled = "mysql://u@h/db?ssl-mode=disabled";
        assert_eq!(mode(disabled, None), "Disabled");
        assert_eq!(mode(disabled, Some(&full)), "VerifyIdentity");
        assert_eq!(mode(disabled, Some(&skip)), "Required");
        let ca = "mysql://u@h/db?ssl-mode=verify_ca";
        assert_eq!(mode(ca, Some(&skip)), "VerifyCa");
        assert_eq!(mode(ca, Some(&full)), "VerifyIdentity");
    }
}
