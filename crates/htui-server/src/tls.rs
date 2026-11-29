//! TLS configuration, bind-address safety policy, and client URL policy (MOD-47 M1, PRD D4).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
pub use tokio_rustls::TlsAcceptor;
use url::Url;

/// How `htui server` secures its HTTP/WebSocket listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsMode {
    /// Plain HTTP allowed only when bound to a loopback IP (`127.0.0.1`, `::1`).
    LoopbackPlain,
    /// Operator explicitly terminates TLS in front of `htui server` (Caddy, nginx, etc.).
    BehindProxy,
    /// Direct TLS inside `htui server` from PEM certificate chain and private key files.
    Direct {
        /// Path to PEM-encoded leaf + intermediate certificate chain.
        cert_path: PathBuf,
        /// Path to PEM-encoded private key.
        key_path: PathBuf,
    },
}

/// Refusal from bind-address, URL, or TLS configuration checks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TlsError {
    /// Refusing to expose plaintext HTTP on a non-loopback address.
    #[error(
        "refusing to bind plaintext HTTP on non-loopback address {0}: provide --tls-cert and --tls-key, or pass --behind-tls-proxy"
    )]
    PlaintextNonLoopbackBind(SocketAddr),
    /// Refusing a non-HTTPS URL for a non-loopback server.
    #[error("refusing insecure http:// server URL for non-loopback host `{0}`: use https://")]
    PlaintextRemoteUrl(String),
    /// Server URL is missing an HTTP(S) scheme or host.
    #[error("invalid server URL `{0}`: expected http:// or https:// with a host")]
    InvalidServerUrl(String),
    /// TLS certificate or key file could not be loaded or parsed.
    #[error("failed to load TLS material ({0}): {1}")]
    InvalidPem(String, String),
}

/// Ensures the process-wide `ring` rustls crypto provider is installed once.
pub fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Validates that `addr` is permitted under `mode` and, for `Direct`, loads the [`TlsAcceptor`]
/// once so callers can reuse it without re-reading PEM files from disk.
///
/// # Errors
///
/// [`TlsError::PlaintextNonLoopbackBind`] or [`TlsError::InvalidPem`].
pub fn prepare_tls(addr: SocketAddr, mode: &TlsMode) -> Result<Option<TlsAcceptor>, TlsError> {
    match mode {
        TlsMode::LoopbackPlain => {
            if !addr.ip().is_loopback() {
                return Err(TlsError::PlaintextNonLoopbackBind(addr));
            }
            Ok(None)
        }
        TlsMode::BehindProxy => Ok(None),
        TlsMode::Direct {
            cert_path,
            key_path,
        } => Ok(Some(load_tls_acceptor(cert_path, key_path)?)),
    }
}

/// Validates that `addr` is permitted under `mode` and, for `Direct`, that TLS files load cleanly.
///
/// # Errors
///
/// [`TlsError::PlaintextNonLoopbackBind`] or [`TlsError::InvalidPem`].
pub fn validate_bind(addr: SocketAddr, mode: &TlsMode) -> Result<(), TlsError> {
    prepare_tls(addr, mode).map(|_| ())
}

/// Loads a [`TlsAcceptor`] from PEM certificate chain and private key files.
///
/// # Errors
///
/// [`TlsError::InvalidPem`] if either file is missing, unreadable, empty, or invalid.
pub fn load_tls_acceptor(cert_path: &Path, key_path: &Path) -> Result<TlsAcceptor, TlsError> {
    install_crypto_provider();
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|err| TlsError::InvalidPem(cert_path.display().to_string(), err.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| TlsError::InvalidPem(cert_path.display().to_string(), err.to_string()))?;
    if certs.is_empty() {
        return Err(TlsError::InvalidPem(
            cert_path.display().to_string(),
            "no PEM certificates found".to_owned(),
        ));
    }
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|err| TlsError::InvalidPem(key_path.display().to_string(), err.to_string()))?;

    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|err| TlsError::InvalidPem(cert_path.display().to_string(), err.to_string()))?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Validates that a worker's target server URL uses `https://`, or `http://` on loopback only,
/// and never embeds username/password credentials.
///
/// # Errors
///
/// [`TlsError::InvalidServerUrl`] or [`TlsError::PlaintextRemoteUrl`].
pub fn validate_server_url(url: &Url) -> Result<(), TlsError> {
    let Some(host) = url.host_str() else {
        return Err(TlsError::InvalidServerUrl(url.as_str().to_owned()));
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(TlsError::InvalidServerUrl(
            "server URL must not contain embedded credentials".to_owned(),
        ));
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            if is_loopback_host(host) {
                Ok(())
            } else {
                Err(TlsError::PlaintextRemoteUrl(host.to_owned()))
            }
        }
        _ => Err(TlsError::InvalidServerUrl(url.as_str().to_owned())),
    }
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[test]
    fn non_loopback_plaintext_bind_is_refused() {
        let public_v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 7433);
        let err = validate_bind(public_v4, &TlsMode::LoopbackPlain).expect_err("must refuse");
        assert!(matches!(err, TlsError::PlaintextNonLoopbackBind(_)));

        let loopback_v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7433);
        validate_bind(loopback_v4, &TlsMode::LoopbackPlain).expect("loopback v4 ok");

        let loopback_v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 7433);
        validate_bind(loopback_v6, &TlsMode::LoopbackPlain).expect("loopback v6 ok");

        validate_bind(public_v4, &TlsMode::BehindProxy).expect("proxy mode allows non-loopback");
    }

    #[test]
    fn remote_http_url_is_refused_and_loopback_http_is_allowed() {
        validate_server_url(&Url::parse("https://htui.example.com:7433").unwrap())
            .expect("remote https ok");
        validate_server_url(&Url::parse("http://127.0.0.1:7433").unwrap())
            .expect("loopback http v4 ok");
        validate_server_url(&Url::parse("http://localhost:7433").unwrap())
            .expect("loopback localhost ok");
        validate_server_url(&Url::parse("http://[::1]:7433").unwrap())
            .expect("loopback http v6 ok");

        let err = validate_server_url(&Url::parse("http://10.0.0.5:7433").unwrap())
            .expect_err("remote http refused");
        assert!(matches!(err, TlsError::PlaintextRemoteUrl(_)));

        for with_creds in [
            "https://user:pass@htui.example.com:7433",
            "https://token@htui.example.com:7433",
            "http://user@127.0.0.1:7433",
        ] {
            let err = validate_server_url(&Url::parse(with_creds).unwrap())
                .expect_err("embedded credentials refused");
            assert!(matches!(err, TlsError::InvalidServerUrl(_)));
        }
    }
}
