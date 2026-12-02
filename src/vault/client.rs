//! Minimal, read-only HTTP client for the Vault endpoints `vlt` needs.
//!
//! Read-only by construction: the only HTTP verbs this module can emit are
//! `GET` and `LIST` (see [`Verb`]). There are no write methods.

use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::{Method, StatusCode, Url};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroizing;

use super::VaultError;
use super::stats::{Endpoint, RequestStats};

/// Largest successful response vlt will buffer. Real answers (a big directory
/// listing, the resultant ACL) are a few MiB at most; the cap only stops a
/// hostile or broken server from making vlt allocate without end.
const MAX_BODY: usize = 32 * 1024 * 1024;
/// Largest error body vlt will read. Only the short `errors` strings are used.
const MAX_ERROR_BODY: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
enum Verb {
    Get,
    List,
}

impl Verb {
    fn method(self) -> Method {
        match self {
            Verb::Get => Method::GET,
            Verb::List => Method::from_bytes(b"LIST").expect("LIST is a valid HTTP method token"),
        }
    }
}

/// Result of `auth/token/lookup-self`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInfo {
    pub display_name: String,
    /// Remaining TTL at lookup time; `None` for non-expiring tokens.
    pub ttl: Option<Duration>,
}

/// A KV v2 secret version. Field values are kept in `SecretString`, so the copy
/// held here is zeroized on drop and never printed by `Debug`.
///
/// That is the whole guarantee. Plaintext can still exist elsewhere for a while:
/// in the HTTP stack's buffers (reqwest/hyper `Bytes` chunks), in the cache of
/// anything that rendered or copied a value (terminal buffer, clipboard, the
/// OS), and in memory the allocator freed without wiping. The response body vlt
/// reads itself and the clipboard read-back are zeroized, and values are moved,
/// not cloned, into this type.
#[derive(Debug)]
pub struct SecretData {
    pub fields: Vec<(String, SecretString)>,
    pub version: Option<u64>,
    pub created_time: Option<String>,
}

/// A secret's metadata (`GET {mount}/metadata/{path}`): versions and custom metadata,
/// never values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretMeta {
    pub current_version: Option<u64>,
    pub max_versions: Option<u64>,
    pub created_time: Option<String>,
    pub updated_time: Option<String>,
    pub custom: Vec<(String, String)>,
    /// Newest first.
    pub versions: Vec<VersionMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionMeta {
    pub version: u64,
    pub created_time: Option<String>,
    pub deleted: bool,
    pub destroyed: bool,
}

/// The server behind the address: HashiCorp Vault or its fork OpenBao. They share
/// the API vlt uses, but not the web UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Vault,
    OpenBao,
}

/// What `sys/seal-status` tells about the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub flavor: Flavor,
    /// As the server reports it, e.g. `1.15.2+ent` or `2.7.3`.
    pub version: Option<String>,
}

impl ServerInfo {
    /// Major and minor version: `1.15.2+ent` gives `(1, 15)`.
    pub fn release(&self) -> Option<(u64, u64)> {
        let version = self.version.as_deref()?.trim_start_matches('v');
        let mut parts = version.split(['.', '-', '+']);
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        Some((major, minor))
    }
}

impl std::fmt::Display for ServerInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.flavor {
            Flavor::Vault => "Vault",
            Flavor::OpenBao => "OpenBao",
        };
        match &self.version {
            Some(v) => write!(f, "{name} {v}"),
            None => write!(f, "{name}, version unknown"),
        }
    }
}

/// Shown at startup and by `vlt check` for an address that is plain `http` to a
/// non-loopback host.
pub const CLEARTEXT_WARNING: &str =
    "plain http: the token is sent unencrypted over the network, use https";

/// Whether `addr` is a plain `http` address to a host other than loopback
/// (`localhost`, `127.0.0.0/8`, `::1`), so the token would cross the network
/// in cleartext. The Vault CLI accepts such an address silently; vlt only
/// warns. An address that does not parse is not flagged: the client rejects it.
pub fn is_cleartext_remote(addr: &str) -> bool {
    let Ok(url) = Url::parse(addr) else {
        return false;
    };
    if url.scheme() != "http" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => !host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
    }
}

pub struct VaultClient {
    http: reqwest::Client,
    base: Url,
    token: SecretString,
    namespace: Option<String>,
    stats: Arc<RequestStats>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    errors: Vec<String>,
}

impl VaultClient {
    pub fn new(
        addr: &str,
        token: SecretString,
        namespace: Option<String>,
    ) -> Result<Self, VaultError> {
        let base = Url::parse(addr)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .ok_or_else(|| VaultError::Unreachable(format!("invalid Vault address `{addr}`")))?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("vlt/", env!("CARGO_PKG_VERSION")))
            // The token travels in a custom header, which reqwest keeps on
            // cross-host redirects. Following none means it only ever goes to
            // the configured address; `send` turns a redirect into an error.
            .redirect(reqwest::redirect::Policy::none())
            // Belt and braces: an https address can never fall back to http.
            .https_only(base.scheme() == "https")
            .build()
            .map_err(|e| VaultError::Unreachable(e.to_string()))?;
        Ok(Self {
            http,
            base,
            token,
            namespace,
            stats: Arc::default(),
        })
    }

    /// Count into `stats` instead of the client's own counters, so they outlive it.
    #[must_use]
    pub fn with_stats(mut self, stats: Arc<RequestStats>) -> Self {
        self.stats = stats;
        self
    }

    /// The counters this client adds to.
    pub fn stats(&self) -> &Arc<RequestStats> {
        &self.stats
    }

    /// Number of HTTP requests issued so far (for diagnostics).
    pub fn request_count(&self) -> usize {
        self.stats.total()
    }

    /// The request URL for `path`, refused when a segment is `.`, `..` or holds a
    /// control character (see [`super::valid_segment`]).
    fn url(&self, path: &str) -> Result<Url, VaultError> {
        if !super::valid_path(path) {
            return Err(VaultError::InvalidPath(path.to_owned()));
        }
        let mut url = self.base.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .expect("http(s) URLs always have a path");
            segments.pop_if_empty().push("v1");
            for segment in path.split('/').filter(|s| !s.is_empty()) {
                segments.push(segment);
            }
        }
        Ok(url)
    }

    async fn request(
        &self,
        verb: Verb,
        endpoint: Endpoint,
        path: &str,
    ) -> Result<Value, VaultError> {
        self.request_query(verb, endpoint, path, None).await
    }

    /// As `request`, with one query parameter (a KV v2 `version`).
    async fn request_query(
        &self,
        verb: Verb,
        endpoint: Endpoint,
        path: &str,
        query: Option<(&str, &str)>,
    ) -> Result<Value, VaultError> {
        // Refused before it counts as a request: nothing is sent.
        let mut url = self.url(path).inspect_err(|e| tracing::debug!("{e}"))?;
        if let Some((key, value)) = query {
            url.query_pairs_mut().append_pair(key, value);
        }
        let _in_flight = self.stats.start(endpoint);
        let started = Instant::now();
        let result = self.send(verb, url).await;
        let ms = started.elapsed().as_millis() as u64;
        // Paths and statuses only: a response body may hold secret values.
        match &result {
            Ok(_) => tracing::debug!("{} {path} ok, {ms}ms", verb.method()),
            Err(e) => {
                self.stats.fail();
                tracing::debug!("{} {path} failed, {ms}ms: {e}", verb.method());
            }
        }
        result
    }

    async fn send(&self, verb: Verb, url: Url) -> Result<Value, VaultError> {
        let mut req = self
            .http
            .request(verb.method(), url)
            .header("X-Vault-Token", self.token.expose_secret())
            .header("X-Vault-Request", "true");
        if let Some(ns) = &self.namespace {
            req = req.header("X-Vault-Namespace", ns);
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| VaultError::Unreachable(error_chain(&e)))?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(VaultError::Redirected(redirect_origin(&resp)));
        }
        if status.is_success() {
            if status == StatusCode::NO_CONTENT {
                return Ok(Value::Null);
            }
            let body = read_limited(&mut resp, MAX_BODY).await?;
            return serde_json::from_slice(&body).map_err(|e| VaultError::Other {
                status: status.as_u16(),
                message: format!("invalid JSON response: {e}"),
            });
        }
        let retry_after = retry_after(resp.headers());
        // An oversized or unreadable error body only loses the message: the
        // status alone decides how the error is classified.
        let message = read_limited(&mut resp, MAX_ERROR_BODY)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<ErrorBody>(&b).ok())
            .map(|b| b.errors.join("; "))
            .unwrap_or_default();
        Err(match status {
            StatusCode::FORBIDDEN => VaultError::Forbidden,
            StatusCode::NOT_FOUND => VaultError::NotFound,
            StatusCode::UNAUTHORIZED => VaultError::Unauthenticated,
            // Rate limit quotas, and sealed, standby or overloaded nodes
            // (often behind a load balancer): worth another try shortly.
            StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT => VaultError::Transient {
                status: status.as_u16(),
                message,
                retry_after,
            },
            _ => VaultError::Other {
                status: status.as_u16(),
                message,
            },
        })
    }

    /// `GET auth/token/lookup-self`. A 403 here means the token itself is bad.
    pub async fn lookup_self(&self) -> Result<TokenInfo, VaultError> {
        let body = self
            .request(Verb::Get, Endpoint::LookupSelf, "auth/token/lookup-self")
            .await
            .map_err(|e| match e {
                VaultError::Forbidden => VaultError::Unauthenticated,
                other => other,
            })?;
        let data = &body["data"];
        let ttl = data["ttl"]
            .as_u64()
            .filter(|t| *t > 0)
            .map(Duration::from_secs);
        let display_name = data["display_name"].as_str().unwrap_or("token").to_owned();
        Ok(TokenInfo { display_name, ttl })
    }

    /// Which server this is (`GET sys/seal-status`). The endpoint needs no token,
    /// answers on standby nodes too, and reads nothing from the secret stores.
    /// Neither server names itself, so the fields tell: OpenBao reports a
    /// `commit_date` where Vault reports a `build_date`.
    pub async fn server_info(&self) -> Result<ServerInfo, VaultError> {
        let body = self
            .request(Verb::Get, Endpoint::SealStatus, "sys/seal-status")
            .await?;
        let flavor = if body.get("commit_date").is_some() {
            Flavor::OpenBao
        } else {
            Flavor::Vault
        };
        let version = body["version"]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        Ok(ServerInfo { flavor, version })
    }

    /// KV v2 mounts visible to the token (`GET sys/internal/ui/mounts`),
    /// returned without trailing slash, sorted.
    pub async fn list_kv_mounts(&self) -> Result<Vec<String>, VaultError> {
        let body = self
            .request(Verb::Get, Endpoint::Mounts, "sys/internal/ui/mounts")
            .await?;
        let mut mounts: Vec<String> = body["data"]["secret"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, m)| m["type"] == "kv" && m["options"]["version"] == "2")
            .map(|(path, _)| path.trim_end_matches('/').to_owned())
            .collect();
        mounts.sort();
        Ok(mounts)
    }

    /// The token's resultant ACL (`GET sys/internal/ui/resultant-acl`), used to
    /// find listable subtrees when a mount root cannot be listed.
    pub async fn resultant_acl(&self) -> Result<Value, VaultError> {
        let mut body = self
            .request(Verb::Get, Endpoint::Acl, "sys/internal/ui/resultant-acl")
            .await?;
        Ok(body["data"].take())
    }

    /// `LIST {mount}/metadata/{dir}`: immediate children, directories end with `/`.
    /// A 404 (empty or missing directory) yields an empty list.
    pub async fn list(&self, mount: &str, dir: &str) -> Result<Vec<String>, VaultError> {
        match self
            .request(
                Verb::List,
                Endpoint::List,
                &format!("{mount}/metadata/{dir}"),
            )
            .await
        {
            Ok(body) => Ok(body["data"]["keys"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()),
            Err(VaultError::NotFound) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// `GET {mount}/metadata/{path}`: versions and custom metadata, no values.
    pub async fn metadata(&self, mount: &str, path: &str) -> Result<SecretMeta, VaultError> {
        let body = self
            .request(
                Verb::Get,
                Endpoint::Metadata,
                &format!("{mount}/metadata/{path}"),
            )
            .await?;
        let data = &body["data"];
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let mut versions: Vec<VersionMeta> = data["versions"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(n, v)| {
                Some(VersionMeta {
                    version: n.parse().ok()?,
                    created_time: text(&v["created_time"]),
                    deleted: text(&v["deletion_time"]).is_some(),
                    destroyed: v["destroyed"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        versions.sort_by_key(|v| std::cmp::Reverse(v.version));
        let custom = data["custom_metadata"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                )
            })
            .collect();
        Ok(SecretMeta {
            current_version: data["current_version"].as_u64(),
            max_versions: data["max_versions"].as_u64().filter(|n| *n > 0),
            created_time: text(&data["created_time"]),
            updated_time: text(&data["updated_time"]),
            custom,
            versions,
        })
    }

    /// `GET {mount}/data/{path}`: the current version of a secret.
    pub async fn read(&self, mount: &str, path: &str) -> Result<SecretData, VaultError> {
        self.read_version(mount, path, None).await
    }

    /// `GET {mount}/data/{path}?version={n}`: one version of a secret, or the current
    /// one when `version` is `None`.
    pub async fn read_version(
        &self,
        mount: &str,
        path: &str,
        version: Option<u64>,
    ) -> Result<SecretData, VaultError> {
        let version = version.map(|v| v.to_string());
        let mut body = self
            .request_query(
                Verb::Get,
                Endpoint::Read,
                &format!("{mount}/data/{path}"),
                version.as_deref().map(|v| ("version", v)),
            )
            .await?;
        secret_data(body["data"].take())
    }
}

/// Builds a [`SecretData`] from the `data` object of a KV v2 read, taking
/// ownership so each value is moved into its `SecretString` rather than copied:
/// no second plaintext copy is left behind in the parsed JSON.
fn secret_data(mut data: Value) -> Result<SecretData, VaultError> {
    let fields = match data["data"].take() {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| {
                let text = match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, SecretString::from(text))
            })
            .collect(),
        // A soft-deleted current version has `data: null`.
        _ => return Err(VaultError::NotFound),
    };
    Ok(SecretData {
        fields,
        version: data["metadata"]["version"].as_u64(),
        created_time: data["metadata"]["created_time"].as_str().map(str::to_owned),
    })
}

/// Read the body of `resp`, giving up as soon as it passes `limit` bytes. The
/// `Content-Length` check refuses an honest oversized body without reading it;
/// the running total covers chunked bodies and a header that lies.
///
/// The body may hold secret values, so it is zeroized when dropped. It is sized
/// up front from `Content-Length` (when honest) so growing it does not leave
/// freed, unzeroized copies behind.
async fn read_limited(
    resp: &mut reqwest::Response,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let too_large = || VaultError::ResponseTooLarge { limit };
    let declared = resp.content_length();
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    let mut body = Zeroizing::new(Vec::with_capacity(
        declared.map_or(0, |n| n as usize).min(limit),
    ));
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| VaultError::Unreachable(error_chain(&e)))?
    {
        if body.len() + chunk.len() > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Where a redirect points, as `scheme://host:port`: enough to fix the address,
/// without echoing a path or query the server chose.
fn redirect_origin(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .and_then(|l| resp.url().join(l).ok())
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null")
        .unwrap_or_else(|| "an unknown location".to_owned())
}

/// `Retry-After` in whole seconds. Vault sends seconds; an HTTP date is
/// ignored, and the caller falls back to its own backoff.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(Duration::from_secs)
}

fn error_chain(err: &dyn std::error::Error) -> String {
    let mut msg = err.to_string();
    let mut source = err.source();
    while let Some(s) = source {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn exposed(data: &SecretData) -> Vec<(&str, &str)> {
        data.fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.expose_secret()))
            .collect()
    }

    #[test]
    fn secret_data_keeps_string_values_and_stringifies_the_rest() {
        let data = serde_json::json!({
            "data": {"password": "hunter2", "port": 5432, "tls": true},
            "metadata": {"version": 3, "created_time": "2024-01-01T00:00:00Z"},
        });
        let secret = secret_data(data).unwrap();
        let mut fields = exposed(&secret);
        fields.sort();
        assert_eq!(
            fields,
            [("password", "hunter2"), ("port", "5432"), ("tls", "true")]
        );
        assert_eq!(secret.version, Some(3));
        assert_eq!(secret.created_time.as_deref(), Some("2024-01-01T00:00:00Z"));
    }

    #[test]
    fn secret_data_of_a_soft_deleted_version_is_not_found() {
        let data = serde_json::json!({"data": null, "metadata": {"version": 2}});
        assert!(matches!(secret_data(data), Err(VaultError::NotFound)));
    }

    #[test]
    fn plain_http_to_a_remote_host_is_cleartext() {
        for addr in [
            "http://vault.example",
            "http://vault.example:8200",
            "http://10.0.0.5:8200",
            "http://192.168.1.1",
            "http://128.0.0.1",
            "http://[2001:db8::1]:8200",
            "http://localhost.example",
        ] {
            assert!(is_cleartext_remote(addr), "{addr}");
        }
    }

    #[test]
    fn loopback_https_and_invalid_addresses_are_not_flagged() {
        for addr in [
            "http://localhost:8200",
            "http://LOCALHOST",
            "http://localhost.:8200",
            "http://127.0.0.1:8200",
            "http://127.1.2.3",
            "http://[::1]:8200",
            "https://vault.example",
            "https://10.0.0.5:8200",
            "not an address",
            "ftp://vault.example",
        ] {
            assert!(!is_cleartext_remote(addr), "{addr}");
        }
    }

    /// A chunked body has no `Content-Length`, so only the running total can
    /// stop it; wiremock always sets the header, hence a raw socket.
    #[tokio::test]
    async fn chunked_body_past_the_cap_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            let chunk = format!("{:x}\r\n{}\r\n", 64 * 1024, "x".repeat(64 * 1024));
            // Stops when the client hangs up after refusing the body.
            for _ in 0..(MAX_BODY / (64 * 1024) + 8) {
                if sock.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let client = VaultClient::new(
            &format!("http://{addr}"),
            SecretString::from("t".to_owned()),
            None,
        )
        .unwrap();
        let err = client.list("secrets", "big/").await.unwrap_err();
        assert!(
            matches!(err, VaultError::ResponseTooLarge { .. }),
            "{err:?}"
        );
    }
}
