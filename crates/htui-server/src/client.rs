//! HTTP/TLS enrolment & auth verification client for workers (MOD-47 M1).

use std::path::Path;
use std::time::Duration;

use http::{HeaderValue, StatusCode};
use htui_core::model::WORKER_PROTOCOL_MIN;
use reqwest::header::CONTENT_TYPE;
use url::Url;

use crate::protocol::{
    EnrollRequest, EnrollResponse, ErrorBody, HealthResponse, PROTOCOL_VERSION_HEADER,
    WhoamiResponse,
};
use crate::tls::{TlsError, install_crypto_provider, validate_server_url};

const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_ERROR_PREVIEW_CHARS: usize = 512;

/// Errors returned by [`EnrolClient`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// Server URL validation failed (e.g. `http://` to a non-loopback host).
    #[error(transparent)]
    Tls(#[from] TlsError),
    /// Custom CA file could not be read or parsed.
    #[error("failed to load CA certificate `{path}`: {why}")]
    CaCert {
        /// Path to the CA PEM file.
        path: String,
        /// Underlying reason.
        why: String,
    },
    /// Transport or request construction failure.
    #[error("server request failed: {0}")]
    Transport(String),
    /// Server returned a non-success HTTP status.
    #[error("server returned HTTP {status} ({code}): {message}")]
    Http {
        /// Numeric HTTP status code.
        status: u16,
        /// Structured error code if present.
        code: String,
        /// Human-readable server error message.
        message: String,
    },
    /// Response JSON failed to deserialize.
    #[error("invalid server response: {0}")]
    Decode(String),
}

/// Client for `/healthz`, `/v1/enroll`, and `/v1/whoami` over HTTPS (or loopback HTTP).
#[derive(Debug, Clone)]
pub struct EnrolClient {
    base_url: Url,
    http: reqwest::Client,
    protocol_version: u16,
}

impl EnrolClient {
    /// Builds an [`EnrolClient`] targeting `base_url`, validating TLS policy (`R-ID-7`, PRD D4).
    ///
    /// # Errors
    ///
    /// [`ClientError::Tls`], [`ClientError::CaCert`], or [`ClientError::Transport`].
    pub fn new(base_url: Url, ca_cert: Option<&Path>) -> Result<Self, ClientError> {
        validate_server_url(&base_url)?;
        install_crypto_provider();
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(ca_path) = ca_cert {
            let pem = std::fs::read(ca_path).map_err(|err| ClientError::CaCert {
                path: ca_path.display().to_string(),
                why: err.to_string(),
            })?;
            let cert = reqwest::Certificate::from_pem(&pem).map_err(|err| ClientError::CaCert {
                path: ca_path.display().to_string(),
                why: err.to_string(),
            })?;
            builder = builder.add_root_certificate(cert);
        }
        let http = builder
            .build()
            .map_err(|err| ClientError::Transport(err.to_string()))?;
        Ok(Self {
            base_url,
            http,
            // The legacy single-version header: 1 is inside every server's range (N-1, MOD-47 M4 D4).
            protocol_version: WORKER_PROTOCOL_MIN,
        })
    }

    /// Overrides the `X-Htui-Protocol-Version` header sent by [`Self::whoami`] (primarily for tests).
    #[must_use]
    pub const fn with_protocol_version(mut self, version: u16) -> Self {
        self.protocol_version = version;
        self
    }

    /// Calls `GET /healthz`.
    ///
    /// # Errors
    ///
    /// [`ClientError`] on transport, HTTP, or JSON errors.
    pub async fn healthz(&self) -> Result<HealthResponse, ClientError> {
        let url = self.endpoint("/healthz")?;
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|err| ClientError::Transport(format_reqwest_err(&err)))?;
        decode_json(resp).await
    }

    /// Calls `POST /v1/enroll` with `req`.
    ///
    /// # Errors
    ///
    /// [`ClientError`] on transport, HTTP refusal (`401`/`409`/`426`), or JSON errors.
    pub async fn enroll(&self, req: &EnrollRequest) -> Result<EnrollResponse, ClientError> {
        let url = self.endpoint("/v1/enroll")?;
        let body = serde_json::to_vec(req).map_err(|err| ClientError::Decode(err.to_string()))?;
        let resp = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|err| ClientError::Transport(format_reqwest_err(&err)))?;
        decode_json(resp).await
    }

    /// Calls `GET /v1/whoami` authenticating with `worker_key` and `X-Htui-Protocol-Version`.
    ///
    /// # Errors
    ///
    /// [`ClientError`] on transport, HTTP (`401`/`426`), or JSON errors.
    pub async fn whoami(&self, worker_key: &str) -> Result<WhoamiResponse, ClientError> {
        let url = self.endpoint("/v1/whoami")?;
        let ver_val = HeaderValue::from_str(&self.protocol_version.to_string())
            .map_err(|err| ClientError::Transport(err.to_string()))?;
        let resp = self
            .http
            .get(url)
            .bearer_auth(worker_key)
            .header(PROTOCOL_VERSION_HEADER, ver_val)
            .send()
            .await
            .map_err(|err| ClientError::Transport(format_reqwest_err(&err)))?;
        decode_json(resp).await
    }

    fn endpoint(&self, path: &str) -> Result<Url, ClientError> {
        let trimmed = path.trim_start_matches('/');
        let mut base = self.base_url.clone();
        if !base.path().ends_with('/') {
            let new_path = format!("{}/", base.path());
            base.set_path(&new_path);
        }
        base.join(trimmed)
            .map_err(|err| ClientError::Transport(err.to_string()))
    }
}

async fn decode_json<T: serde::de::DeserializeOwned>(
    mut resp: reqwest::Response,
) -> Result<T, ClientError> {
    let status = resp.status();
    if let Some(len) = resp.content_length()
        && usize::try_from(len).is_ok_and(|n| n > MAX_RESPONSE_BYTES)
    {
        return Err(ClientError::Decode(format!(
            "server response exceeds {MAX_RESPONSE_BYTES} byte limit"
        )));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| ClientError::Transport(format_reqwest_err(&err)))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(ClientError::Decode(format!(
                "server response exceeds {MAX_RESPONSE_BYTES} byte limit"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        return Err(parse_error_body(status, &buf));
    }
    serde_json::from_slice(&buf).map_err(|err| ClientError::Decode(err.to_string()))
}

fn parse_error_body(status: StatusCode, bytes: &[u8]) -> ClientError {
    if let Ok(body) = serde_json::from_slice::<ErrorBody>(bytes) {
        return ClientError::Http {
            status: status.as_u16(),
            code: body.code,
            message: body.error,
        };
    }
    let raw = String::from_utf8_lossy(bytes);
    let message: String = raw.chars().take(MAX_ERROR_PREVIEW_CHARS).collect();
    ClientError::Http {
        status: status.as_u16(),
        code: status.canonical_reason().unwrap_or("http_error").to_owned(),
        message,
    }
}

fn format_reqwest_err(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        out.push_str(": ");
        out.push_str(&src.to_string());
        cur = src.source();
    }
    out
}
