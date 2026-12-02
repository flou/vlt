//! `vlt check` against a fake Vault (wiremock).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use secrecy::SecretString;
use serde_json::json;
use vlt::cache;
use vlt::check::{self, Verdict};
use vlt::config::{self, FileConfig, FoundToken, TokenSource};
use vlt::index::{Index, SecretEntry};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn token(t: Option<&str>) -> FoundToken {
    FoundToken {
        source: TokenSource::Env,
        token: t.map(|t| SecretString::from(t.to_owned())),
    }
}

async fn get(server: &MockServer, url: &str, code: u16, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(url))
        .respond_with(ResponseTemplate::new(code).set_body_json(body))
        .mount(server)
        .await;
}

async fn report(server: &MockServer, found: FoundToken) -> (Verdict, String) {
    report_with_cache(server, found, None).await
}

async fn report_with_cache(
    server: &MockServer,
    found: FoundToken,
    cache_dir: Option<&Path>,
) -> (Verdict, String) {
    let config = config::resolve(FileConfig::default(), None, Some(&server.uri()), None).unwrap();
    let mut out = Vec::new();
    let verdict = check::run(&config, found, cache_dir, &mut out)
        .await
        .unwrap();
    (verdict, String::from_utf8(out).unwrap())
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vlt-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[tokio::test]
async fn healthy_profile() {
    let server = MockServer::start().await;
    get(
        &server,
        "/v1/auth/token/lookup-self",
        200,
        json!({"data": {"display_name": "oidc-me", "ttl": 7200}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/internal/ui/mounts",
        200,
        json!({"data": {"secret": {
            "secret/": {"type": "kv", "options": {"version": "2"}},
            "old/": {"type": "kv", "options": {"version": "1"}},
        }}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/internal/ui/resultant-acl",
        200,
        json!({"data": {"root": true}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/seal-status",
        200,
        json!({"version": "2.7.3", "commit_date": "2026-11-19T20:06:41Z"}),
    )
    .await;
    let (verdict, out) = report(&server, token(Some("s.good"))).await;
    assert_eq!(verdict, Verdict::Ok, "{out}");
    assert!(out.contains("token    from VAULT_TOKEN"), "{out}");
    assert!(out.contains("account  oidc-me, expires in 2h00m"), "{out}");
    assert!(
        out.contains("server   OpenBao 2.7.3, legacy web UI links"),
        "{out}"
    );
    assert!(out.contains("mounts   secret\n"), "{out}");
    assert!(!out.contains("s.good"), "the token must never be printed");
}

#[tokio::test]
async fn missing_token_stops_before_any_request() {
    let server = MockServer::start().await;
    let (verdict, out) = report(&server, token(None)).await;
    assert_eq!(verdict, Verdict::Unusable);
    assert_eq!(verdict.exit_code(), 2);
    assert!(out.contains("token    FAIL none from VAULT_TOKEN"), "{out}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn plain_http_to_a_remote_host_is_warned_about() {
    let config = config::resolve(
        FileConfig::default(),
        None,
        Some("http://vault.example:8200"),
        None,
    )
    .unwrap();
    let mut out = Vec::new();
    check::run(&config, token(None), None, &mut out)
        .await
        .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("warning  plain http: "), "{out}");
}

#[tokio::test]
async fn loopback_http_is_not_warned_about() {
    let server = MockServer::start().await;
    let (_, out) = report(&server, token(None)).await;
    assert!(!out.contains("warning"), "{out}");
}

#[tokio::test]
async fn ambient_token_for_another_server_is_explained() {
    let server = MockServer::start().await;
    let found = FoundToken {
        source: TokenSource::OtherServer {
            vault_addr: Some("https://vault.prod.example".into()),
        },
        token: None,
    };
    let (verdict, out) = report(&server, found).await;
    assert_eq!(verdict, Verdict::Unusable);
    assert!(out.contains("token    FAIL none: "), "{out}");
    assert!(
        out.contains("VAULT_ADDR is https://vault.prod.example"),
        "{out}"
    );
    assert!(out.contains("token_file"), "{out}");
    assert!(
        out.contains(&format!("VAULT_ADDR={}", server.uri())),
        "{out}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejected_token_is_unusable() {
    let server = MockServer::start().await;
    get(
        &server,
        "/v1/auth/token/lookup-self",
        403,
        json!({"errors": ["permission denied"]}),
    )
    .await;
    let (verdict, out) = report(&server, token(Some("s.bad"))).await;
    assert_eq!(verdict, Verdict::Unusable);
    assert!(
        out.contains("account  FAIL token invalid or expired"),
        "{out}"
    );
}

#[tokio::test]
async fn forbidden_mounts_suggest_roots() {
    let server = MockServer::start().await;
    get(
        &server,
        "/v1/auth/token/lookup-self",
        200,
        json!({"data": {"display_name": "t", "ttl": 0}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/internal/ui/mounts",
        403,
        json!({"errors": ["permission denied"]}),
    )
    .await;
    let (verdict, out) = report(&server, token(Some("s.x"))).await;
    assert_eq!(verdict, Verdict::Failed);
    assert_eq!(verdict.exit_code(), 1);
    assert!(out.contains("account  t, never expires"), "{out}");
    // No seal-status mock: an unknown server does not fail the check.
    assert!(
        out.contains("server   unknown (not found), kv web UI links"),
        "{out}"
    );
    assert!(out.contains("mounts   FAIL permission denied"), "{out}");
    assert!(out.contains("`roots`"), "{out}");
}

#[tokio::test]
async fn reports_the_saved_index_without_changing_the_verdict() {
    let server = MockServer::start().await;
    let dir = temp_dir("index");
    let config = config::resolve(FileConfig::default(), None, Some(&server.uri()), None).unwrap();
    let profile = config.profile();

    let (verdict, out) = report_with_cache(&server, token(None), Some(&dir)).await;
    assert_eq!(verdict, Verdict::Unusable);
    assert!(
        out.contains("index    none saved: the next start crawls"),
        "{out}"
    );

    let index = Index {
        mounts: vec!["secret".into()],
        entries: vec![SecretEntry {
            mount: "secret".into(),
            path: "app/db".into(),
        }],
        unlisted: vec![],
        indexed_at: Some(SystemTime::now()),
    };
    cache::save(&dir, &profile.cache_name(), &profile.addr, &index).unwrap();
    let (verdict, out) = report_with_cache(&server, token(None), Some(&dir)).await;
    assert_eq!(verdict, Verdict::Unusable);
    assert!(out.contains("index    1 secrets, built just now"), "{out}");
    // Read from disk only.
    assert!(server.received_requests().await.unwrap().is_empty());

    cache::save(&dir, &profile.cache_name(), "https://other.example", &index).unwrap();
    let (_, out) = report_with_cache(&server, token(None), Some(&dir)).await;
    assert!(
        out.contains("index    ignored: saved for https://other.example"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn control_characters_from_the_server_are_escaped() {
    let server = MockServer::start().await;
    get(
        &server,
        "/v1/auth/token/lookup-self",
        200,
        json!({"data": {"display_name": "me\u{1b}]52;c;Zm9v\u{7}", "ttl": 0}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/internal/ui/mounts",
        200,
        json!({"data": {"secret": {
            "evil\u{1b}[2J/": {"type": "kv", "options": {"version": "2"}},
        }}}),
    )
    .await;
    get(
        &server,
        "/v1/sys/internal/ui/resultant-acl",
        200,
        json!({"data": {"root": true}}),
    )
    .await;
    let (_, out) = report(&server, token(Some("s.good"))).await;
    assert!(
        out.contains("account  me\\u{1b}]52;c;Zm9v\\u{7}, never expires"),
        "{out}"
    );
    assert!(
        !out.chars().any(|c| c.is_control() && c != '\n'),
        "raw control character in {out:?}"
    );
}

#[tokio::test]
async fn control_characters_in_error_messages_are_escaped() {
    let server = MockServer::start().await;
    get(
        &server,
        "/v1/auth/token/lookup-self",
        500,
        json!({"errors": ["\u{1b}[2Jboom"]}),
    )
    .await;
    let (verdict, out) = report(&server, token(Some("s.good"))).await;
    assert_eq!(verdict, Verdict::Failed, "{out}");
    assert!(out.contains("\\u{1b}[2Jboom"), "{out}");
    assert!(
        !out.chars().any(|c| c.is_control() && c != '\n'),
        "raw control character in {out:?}"
    );
}
