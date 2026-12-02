//! `vlt check` against a fake Vault (wiremock).

use secrecy::SecretString;
use serde_json::json;
use vlt::check::{self, Verdict};
use vlt::config::{self, FileConfig, FoundToken, TokenSource};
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
    let config = config::resolve(FileConfig::default(), None, Some(&server.uri()), None).unwrap();
    let mut out = Vec::new();
    let verdict = check::run(&config, found, &mut out).await.unwrap();
    (verdict, String::from_utf8(out).unwrap())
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
