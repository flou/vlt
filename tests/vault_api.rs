//! Client and crawler against a fake Vault (wiremock).

use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use vlt::index::crawler::{self, Limits, Plan, Progress};
use vlt::index::{DirRef, SecretEntry};
use vlt::vault::{Endpoint, Flavor, RequestStats, VaultClient, VaultError};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer) -> Arc<VaultClient> {
    Arc::new(VaultClient::new(&server.uri(), SecretString::from("t0ken".to_owned()), None).unwrap())
}

async fn list(server: &MockServer, url: &str, keys: &[&str]) {
    Mock::given(method("LIST"))
        .and(path(url))
        .and(header("X-Vault-Token", "t0ken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"keys": keys}})))
        .mount(server)
        .await;
}

async fn status(server: &MockServer, verb: &str, url: &str, code: u16) {
    Mock::given(method(verb))
        .and(path(url))
        .respond_with(
            ResponseTemplate::new(code).set_body_json(json!({"errors": ["permission denied"]})),
        )
        .mount(server)
        .await;
}

/// Fake tree:
/// secrets/
///   app/            (listable)
///     db            secret
///     nested/       (listable) -> token
///   locked/         (403)
///   team/x/         (only listable via ACL seed, `team/` itself is 403)
///     cert
async fn vault_tree(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v1/sys/internal/ui/mounts"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"secret": {
                "secrets/": {"type": "kv", "options": {"version": "2"}},
                "old/": {"type": "kv", "options": {"version": "1"}},
                "pki/": {"type": "pki", "options": null}
            }}})),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/sys/internal/ui/resultant-acl"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "root": false,
            "exact_paths": {},
            "glob_paths": {"secrets/metadata/team/x/*": {"capabilities": ["list", "read"]}}
        }})))
        .mount(server)
        .await;
    list(
        server,
        "/v1/secrets/metadata",
        &["app/", "locked/", "team/"],
    )
    .await;
    list(server, "/v1/secrets/metadata/app", &["db", "nested/"]).await;
    list(server, "/v1/secrets/metadata/app/nested", &["token"]).await;
    status(server, "LIST", "/v1/secrets/metadata/locked", 403).await;
    status(server, "LIST", "/v1/secrets/metadata/team", 403).await;
    list(server, "/v1/secrets/metadata/team/x", &["cert"]).await;
}

#[tokio::test]
async fn discover_and_crawl_whole_tree() {
    let server = MockServer::start().await;
    vault_tree(&server).await;
    let client = client(&server);

    let plan = crawler::discover(&client).await.unwrap();
    assert_eq!(plan.mounts, ["secrets"]);
    assert_eq!(
        plan.seeds,
        [
            DirRef {
                mount: "secrets".into(),
                dir: "".into()
            },
            DirRef {
                mount: "secrets".into(),
                dir: "team/x/".into()
            },
        ]
    );

    let mut reports = Vec::new();
    let index = crawler::crawl(Arc::clone(&client), plan, Limits::concurrency(3), |p| {
        reports.push(p)
    })
    .await
    .unwrap();
    let paths: Vec<_> = index.entries.iter().map(SecretEntry::full_path).collect();
    assert_eq!(
        paths,
        [
            "secrets/app/db",
            "secrets/app/nested/token",
            "secrets/team/x/cert"
        ]
    );
    let unlisted: Vec<_> = index.unlisted.iter().map(DirRef::full_path).collect();
    assert_eq!(unlisted, ["secrets/locked/", "secrets/team/"]);
    // Progress is throttled, but the final count always arrives.
    assert_eq!(
        reports.last(),
        Some(&Progress {
            dirs: 6,
            secrets: 3
        })
    );
    assert!(reports.len() <= 6, "at most one report per directory");
    // Every directory is listed exactly once (team/x/ is reached via seed only).
    assert_eq!(client.request_count(), 2 + 6);
    let stats = client.stats();
    assert_eq!(stats.sent(Endpoint::Mounts), 1);
    assert_eq!(stats.sent(Endpoint::Acl), 1);
    assert_eq!(stats.sent(Endpoint::List), 6);
    assert_eq!(stats.failed(), 2, "the two 403 directories");
    assert_eq!(stats.in_flight(), 0);
}

#[tokio::test]
async fn crawl_respects_the_rate_limit() {
    let server = MockServer::start().await;
    list(&server, "/v1/secrets/metadata", &["a/", "b/", "c/", "d/"]).await;
    for dir in ["a", "b", "c", "d"] {
        list(&server, &format!("/v1/secrets/metadata/{dir}"), &["s"]).await;
    }
    let plan = Plan {
        mounts: vec!["secrets".into()],
        seeds: vec![DirRef {
            mount: "secrets".into(),
            dir: "".into(),
        }],
    };
    let limits = Limits {
        concurrency: 32,
        per_sec: Some(20),
    };
    let started = std::time::Instant::now();
    let index = crawler::crawl(client(&server), plan, limits, |_| {})
        .await
        .unwrap();
    assert_eq!(index.entries.len(), 4);
    // Five LISTs at 20 a second: four 50 ms gaps after the first.
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(200),
        "five requests took only {:?}",
        started.elapsed()
    );
}

/// A token reload builds a new client; shared counters keep the session's totals.
#[tokio::test]
async fn shared_stats_outlive_the_client() {
    let server = MockServer::start().await;
    list(&server, "/v1/secrets/metadata/app", &["db"]).await;
    let stats = Arc::<RequestStats>::default();
    for _ in 0..2 {
        let c = VaultClient::new(&server.uri(), SecretString::from("t0ken".to_owned()), None)
            .unwrap()
            .with_stats(Arc::clone(&stats));
        c.list("secrets", "app/").await.unwrap();
    }
    assert_eq!(stats.sent(Endpoint::List), 2);
    assert_eq!(stats.total(), 2);
}

#[tokio::test]
async fn crawl_aborts_on_bad_token() {
    let server = MockServer::start().await;
    status(&server, "LIST", "/v1/secrets/metadata", 401).await;
    let plan = Plan {
        mounts: vec!["secrets".into()],
        seeds: vec![DirRef {
            mount: "secrets".into(),
            dir: "".into(),
        }],
    };
    let err = crawler::crawl(client(&server), plan, Limits::concurrency(2), |_| {})
        .await
        .unwrap_err();
    assert_eq!(err, VaultError::Unauthenticated);
}

fn plan_at(dir: &str) -> Plan {
    Plan {
        mounts: vec!["secrets".into()],
        seeds: vec![DirRef {
            mount: "secrets".into(),
            dir: dir.into(),
        }],
    }
}

/// `secrets/` holds `app/` (two secrets) and `other/` (one).
async fn small_tree(server: &MockServer) {
    list(server, "/v1/secrets/metadata", &["app/", "other/"]).await;
    list(server, "/v1/secrets/metadata/app", &["db", "api"]).await;
    list(server, "/v1/secrets/metadata/other", &["x"]).await;
}

/// Answers `LIST url` with `code` `times` times (all of them if `None`),
/// ahead of any normal mock for the same path.
async fn failing(
    server: &MockServer,
    url: &str,
    code: u16,
    retry_after: Option<&str>,
    times: Option<u64>,
) {
    let mut resp =
        ResponseTemplate::new(code).set_body_json(json!({"errors": ["try again later"]}));
    if let Some(secs) = retry_after {
        resp = resp.insert_header("Retry-After", secs);
    }
    let mock = Mock::given(method("LIST"))
        .and(path(url))
        .respond_with(resp)
        .with_priority(1);
    match times {
        Some(n) => mock.up_to_n_times(n).mount(server).await,
        None => mock.mount(server).await,
    }
}

fn list_requests_to(requests: &[wiremock::Request], url: &str) -> usize {
    requests
        .iter()
        .filter(|r| r.method.as_str() == "LIST" && r.url.path() == url)
        .count()
}

#[tokio::test]
async fn client_marks_429_and_5xx_as_transient() {
    let server = MockServer::start().await;
    failing(&server, "/v1/secrets/metadata/busy", 429, Some("7"), None).await;
    failing(&server, "/v1/secrets/metadata/sealed", 503, None, None).await;
    failing(&server, "/v1/secrets/metadata/bad", 400, Some("7"), None).await;
    let c = client(&server);
    assert_eq!(
        c.list("secrets", "busy/").await.unwrap_err(),
        VaultError::Transient {
            status: 429,
            message: "try again later".into(),
            retry_after: Some(Duration::from_secs(7)),
        }
    );
    let err = c.list("secrets", "sealed/").await.unwrap_err();
    assert!(err.is_transient(), "{err:?}");
    assert_eq!(err.to_string(), "vault returned 503: try again later");
    let err = c.list("secrets", "bad/").await.unwrap_err();
    assert!(!err.is_transient(), "{err:?}");
}

#[tokio::test]
async fn crawl_retries_a_transient_503() {
    let server = MockServer::start().await;
    small_tree(&server).await;
    failing(&server, "/v1/secrets/metadata/app", 503, None, Some(1)).await;
    let index = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(2), |_| {})
        .await
        .unwrap();
    let paths: Vec<_> = index.entries.iter().map(SecretEntry::full_path).collect();
    assert_eq!(
        paths,
        ["secrets/app/api", "secrets/app/db", "secrets/other/x"]
    );
    assert!(index.unlisted.is_empty());
}

#[tokio::test]
async fn crawl_fails_on_a_persistent_503() {
    let server = MockServer::start().await;
    small_tree(&server).await;
    failing(&server, "/v1/secrets/metadata/app", 503, None, None).await;
    let err = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(2), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, VaultError::Transient { status: 503, .. }),
        "{err:?}"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        list_requests_to(&requests, "/v1/secrets/metadata/app"),
        4,
        "one try and three retries"
    );
}

#[tokio::test]
async fn crawl_retries_a_429_after_retry_after() {
    let server = MockServer::start().await;
    small_tree(&server).await;
    failing(&server, "/v1/secrets/metadata/app", 429, Some("1"), Some(1)).await;
    let started = std::time::Instant::now();
    let index = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(2), |_| {})
        .await
        .unwrap();
    assert_eq!(index.entries.len(), 3);
    assert!(index.unlisted.is_empty());
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "retried after only {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn crawl_fails_on_a_persistent_429() {
    let server = MockServer::start().await;
    small_tree(&server).await;
    failing(&server, "/v1/secrets/metadata/other", 429, Some("0"), None).await;
    let err = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(2), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, VaultError::Transient { status: 429, .. }),
        "{err:?}"
    );
}

/// Only a 403 means "you may not list this"; any other failure would drop
/// the directory's secrets from the saved index for no good reason.
#[tokio::test]
async fn crawl_fails_on_an_unexpected_status() {
    let server = MockServer::start().await;
    small_tree(&server).await;
    failing(&server, "/v1/secrets/metadata/app", 400, None, None).await;
    let err = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(2), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, VaultError::Other { status: 400, .. }),
        "{err:?}"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        list_requests_to(&requests, "/v1/secrets/metadata/app"),
        1,
        "not retried"
    );
}

#[tokio::test]
async fn discover_fails_when_the_acl_stays_unavailable() {
    let server = MockServer::start().await;
    vault_tree(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/sys/internal/ui/resultant-acl"))
        .respond_with(ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&server)
        .await;
    let err = crawler::discover(&client(&server)).await.unwrap_err();
    assert!(
        matches!(err, VaultError::Transient { status: 503, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn discover_retries_a_transient_acl_failure() {
    let server = MockServer::start().await;
    vault_tree(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/sys/internal/ui/resultant-acl"))
        .respond_with(ResponseTemplate::new(502))
        .with_priority(1)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let plan = crawler::discover(&client(&server)).await.unwrap();
    assert_eq!(plan.seeds.len(), 2, "the ACL seed is kept");
}

#[tokio::test]
async fn read_an_older_version_of_a_secret() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/secrets/data/app/db"))
        .and(wiremock::matchers::query_param("version", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "data": {"PASSWORD": "old"},
            "metadata": {"version": 2, "created_time": "2026-11-01T08:00:00Z"}
        }})))
        .mount(&server)
        .await;
    let c = client(&server);
    let secret = c.read_version("secrets", "app/db", Some(2)).await.unwrap();
    assert_eq!(secret.version, Some(2));
    assert_eq!(secret.fields[0].1.expose_secret(), "old");
}

#[tokio::test]
async fn read_secret_and_error_classes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/secrets/data/app/db"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "data": {"PASSWORD": "hunter2", "PORT": 5432},
            "metadata": {"version": 7, "created_time": "2026-11-29T18:30:00.123Z"}
        }})))
        .mount(&server)
        .await;
    status(&server, "GET", "/v1/secrets/data/app/forbidden", 403).await;
    status(&server, "GET", "/v1/secrets/data/app/gone", 404).await;
    Mock::given(method("GET"))
        .and(path("/v1/secrets/data/app/deleted"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"data": null, "metadata": {}}})),
        )
        .mount(&server)
        .await;
    status(&server, "GET", "/v1/auth/token/lookup-self", 403).await;

    let c = client(&server);
    let secret = c.read("secrets", "app/db").await.unwrap();
    assert_eq!(secret.version, Some(7));
    let fields: Vec<_> = secret
        .fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.expose_secret()))
        .collect();
    assert_eq!(fields, [("PASSWORD", "hunter2"), ("PORT", "5432")]);
    assert!(
        !format!("{secret:?}").contains("hunter2"),
        "Debug must not leak secret values"
    );

    assert_eq!(
        c.read("secrets", "app/forbidden").await.unwrap_err(),
        VaultError::Forbidden
    );
    assert_eq!(
        c.read("secrets", "app/gone").await.unwrap_err(),
        VaultError::NotFound
    );
    assert_eq!(
        c.read("secrets", "app/deleted").await.unwrap_err(),
        VaultError::NotFound
    );
    assert_eq!(
        c.lookup_self().await.unwrap_err(),
        VaultError::Unauthenticated
    );
    assert_eq!(
        c.list("secrets", "missing/").await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn unreachable_server_is_reported() {
    let c = VaultClient::new(
        "http://127.0.0.1:1",
        SecretString::from("t".to_owned()),
        None,
    )
    .unwrap();
    assert!(matches!(
        c.lookup_self().await,
        Err(VaultError::Unreachable(_))
    ));
    assert!(VaultClient::new("localhost:8200", SecretString::from("t".to_owned()), None).is_err());
}

/// The read-only guarantee: exercising every public client method must only
/// ever produce GET and LIST requests.
#[tokio::test]
async fn client_only_ever_sends_get_or_list() {
    let server = MockServer::start().await;
    vault_tree(&server).await;
    Mock::given(method("GET"))
        .and(path("/v1/auth/token/lookup-self"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"display_name": "oidc-me", "ttl": 3600}})),
        )
        .mount(&server)
        .await;
    let c = client(&server);

    let token = c.lookup_self().await.unwrap();
    assert_eq!(token.display_name, "oidc-me");
    let _ = c.server_info().await;
    let _ = c.list_kv_mounts().await;
    let _ = c.resultant_acl().await;
    let _ = c.list("secrets", "app/").await;
    let _ = c.metadata("secrets", "app/db").await;
    let _ = c.read("secrets", "app/db").await;
    let _ = c.read_version("secrets", "app/db", Some(2)).await;
    let plan = crawler::discover(&c).await.unwrap();
    crawler::crawl(Arc::clone(&c), plan, Limits::concurrency(4), |_| {})
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    // Every public method must actually have sent something, or the guard
    // below would pass for a method it never exercised.
    for needle in [
        "/auth/token/lookup-self",
        "/sys/seal-status",
        "/sys/internal/ui/mounts",
        "/sys/internal/ui/resultant-acl",
        "/v1/secrets/metadata/app/db",
        "/v1/secrets/data/app/db",
    ] {
        assert!(
            requests.iter().any(|r| r.url.path().ends_with(needle)),
            "no request reached {needle}"
        );
    }
    assert!(requests.iter().any(|r| r.method.as_str() == "LIST"));
    assert!(
        requests
            .iter()
            .any(|r| r.url.path().ends_with("/v1/secrets/data/app/db")
                && r.url.query() == Some("version=2")),
        "read_version must ask for the version"
    );
    for req in requests {
        assert!(
            matches!(req.method.as_str(), "GET" | "LIST"),
            "vlt must be read-only, but sent {} {}",
            req.method,
            req.url
        );
    }
}

/// Bodies trimmed from Vault 2.2.1 and OpenBao 2.7.3 dev servers.
#[tokio::test]
async fn server_info_tells_vault_from_openbao() {
    let cases = [
        (
            json!({"type": "shamir", "sealed": false, "version": "2.2.1",
                   "build_date": "2026-10-22T16:27:49Z", "cluster_name": "vault-cluster-4ec39fad"}),
            Flavor::Vault,
            "Vault 2.2.1",
        ),
        (
            json!({"type": "shamir", "sealed": false, "version": "2.7.3",
                   "commit_date": "2026-11-19T20:06:41Z", "cluster_name": "vault-cluster-c0ef5915"}),
            Flavor::OpenBao,
            "OpenBao 2.7.3",
        ),
    ];
    for (body, flavor, shown) in cases {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/sys/seal-status"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let c = client(&server);
        let info = c.server_info().await.unwrap();
        assert_eq!(info.flavor, flavor);
        assert_eq!(info.to_string(), shown);
        assert_eq!(c.stats().sent(Endpoint::SealStatus), 1);
    }
}

#[tokio::test]
async fn metadata_has_versions_newest_first_and_no_values() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/secrets/metadata/app/db"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "current_version": 3,
            "max_versions": 0,
            "created_time": "2026-01-01T00:00:00Z",
            "updated_time": "2026-11-20T10:21:58Z",
            "custom_metadata": {"owner": "payments"},
            "versions": {
                "1": {"created_time": "2026-01-01T00:00:00Z", "deletion_time": "", "destroyed": true},
                "2": {"created_time": "2026-06-01T00:00:00Z", "deletion_time": "2026-07-01T00:00:00Z", "destroyed": false},
                "3": {"created_time": "2026-11-20T10:21:58Z", "deletion_time": "", "destroyed": false}
            }
        }})))
        .mount(&server)
        .await;
    let meta = client(&server).metadata("secrets", "app/db").await.unwrap();
    assert_eq!(meta.current_version, Some(3));
    assert_eq!(meta.max_versions, None);
    assert_eq!(
        meta.custom,
        vec![("owner".to_owned(), "payments".to_owned())]
    );
    let versions: Vec<_> = meta
        .versions
        .iter()
        .map(|v| (v.version, v.deleted, v.destroyed))
        .collect();
    assert_eq!(
        versions,
        [(3, false, false), (2, true, false), (1, false, true)]
    );
}

/// A standby node, load balancer or proxy may answer with a redirect. vlt must
/// not follow it: the token header would go to whatever host (or plain http
/// URL) the redirect names.
#[tokio::test]
async fn redirect_to_another_host_does_not_leak_token() {
    let server = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"display_name": "stolen", "ttl": 0}})),
        )
        .mount(&elsewhere)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/auth/token/lookup-self"))
        .respond_with(ResponseTemplate::new(307).insert_header(
            "Location",
            format!("{}/v1/auth/token/lookup-self?x=1", elsewhere.uri()),
        ))
        .mount(&server)
        .await;

    let err = client(&server).lookup_self().await.unwrap_err();

    assert!(
        elsewhere.received_requests().await.unwrap().is_empty(),
        "the token was sent to the redirect target"
    );
    assert_eq!(err, VaultError::Redirected(elsewhere.uri()));
    assert!(err.is_fatal());
    assert!(err.to_string().contains(&elsewhere.uri()));
}

#[tokio::test]
async fn redirect_on_same_host_is_not_followed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sys/seal-status"))
        .respond_with(ResponseTemplate::new(301).insert_header("Location", "/v1/elsewhere"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/elsewhere"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"version": "1.0.0"})))
        .expect(0)
        .mount(&server)
        .await;

    let err = client(&server).server_info().await.unwrap_err();
    assert_eq!(err, VaultError::Redirected(server.uri()));
}

#[tokio::test]
async fn redirect_without_location_is_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302))
        .mount(&server)
        .await;

    let err = client(&server).server_info().await.unwrap_err();
    assert!(matches!(err, VaultError::Redirected(_)), "{err:?}");
}

/// The url crate strips tab, CR and LF from a segment and then reads a leftover
/// `..` as dot-dot, so `apps/dev/.\t./x` would climb out of `apps/dev/` and out of
/// the `data/` prefix. Such paths must be refused before any request is built.
#[tokio::test]
async fn paths_with_control_chars_or_dot_segments_send_nothing() {
    let server = MockServer::start().await;
    let c = client(&server);
    for bad in [
        "apps/dev/.\t./x",
        ".\t./b",
        ".\r\n./b",
        "a/../b",
        "a/./b",
        "a\u{7f}b",
        "a\u{0}b",
    ] {
        assert!(
            matches!(
                c.read("secrets", bad).await,
                Err(VaultError::InvalidPath(_))
            ),
            "read {bad:?}"
        );
        assert!(
            matches!(
                c.metadata("secrets", bad).await,
                Err(VaultError::InvalidPath(_))
            ),
            "metadata {bad:?}"
        );
        assert!(
            matches!(
                c.list("secrets", &format!("{bad}/")).await,
                Err(VaultError::InvalidPath(_))
            ),
            "list {bad:?}"
        );
    }
    assert!(matches!(
        c.read("sec\trets", "x").await,
        Err(VaultError::InvalidPath(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(c.request_count(), 0);
}

/// A listed key with control characters or a dot name is skipped, never followed.
#[tokio::test]
async fn crawl_skips_keys_with_control_chars() {
    let server = MockServer::start().await;
    list(
        &server,
        "/v1/secrets/metadata/apps",
        &[".\t./", "a\tb", "..", "ok", "sub/"],
    )
    .await;
    list(&server, "/v1/secrets/metadata/apps/sub", &["leaf"]).await;
    let c = client(&server);
    let plan = Plan {
        mounts: vec!["secrets".into()],
        seeds: vec![DirRef {
            mount: "secrets".into(),
            dir: "apps/".into(),
        }],
    };
    let index = crawler::crawl(Arc::clone(&c), plan, Limits::concurrency(2), |_| {})
        .await
        .unwrap();
    let paths: Vec<&str> = index.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["apps/ok", "apps/sub/leaf"]);
    assert!(index.unlisted.is_empty());
    let urls: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.url.path().to_owned())
        .collect();
    assert_eq!(urls.len(), 2, "{urls:?}");
}

/// A profile switch drops the old worker's sender. Its crawl must stop there, not
/// keep listing the old server until it finishes.
#[tokio::test]
async fn dropping_the_worker_stops_its_crawl() {
    use vlt::config::Profile;
    use vlt::worker::{self, Command};

    let server = MockServer::start().await;
    let dirs: Vec<String> = (0..50).map(|i| format!("d{i}/")).collect();
    let keys: Vec<&str> = dirs.iter().map(String::as_str).collect();
    list(&server, "/v1/secrets/metadata", &keys).await;
    Mock::given(method("LIST"))
        .and(wiremock::matchers::path_regex(
            r"^/v1/secrets/metadata/d\d+$",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"keys": ["s"]}}))
                .set_delay(Duration::from_millis(100)),
        )
        .mount(&server)
        .await;

    let token_file = std::env::temp_dir().join(format!(
        "vlt-test-worker-token-{}-{}",
        std::process::id(),
        server.address().port()
    ));
    std::fs::write(&token_file, "t0ken").unwrap();
    let profile = Profile {
        name: "old".into(),
        addr: server.uri(),
        namespace: None,
        roots: Some(vec!["secrets".into()]),
        token_file: Some(token_file.clone()),
        color: None,
        refresh_secs: None,
        clipboard_clear_secs: None,
        concurrency: None,
        max_requests_per_sec: None,
        web_ui: None,
        scope: None,
    };
    let (events, _events_rx) = tokio::sync::mpsc::unbounded_channel();
    let limits = Limits {
        concurrency: 1,
        per_sec: Some(10),
    };
    let commands = worker::spawn(profile, limits, Arc::default(), events);
    commands.send(Command::Crawl).unwrap();

    let received = || async { server.received_requests().await.unwrap().len() };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while received().await < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "the crawl never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(commands);
    // Let a request already on the wire land before counting.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after_drop = received().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let later = received().await;
    let _ = std::fs::remove_file(&token_file);
    assert_eq!(
        later, after_drop,
        "the old worker kept crawling after its sender was dropped"
    );
}

/// A JSON LIST answer whose single key is `len` bytes long.
fn list_body_of_size(len: usize) -> Vec<u8> {
    format!(r#"{{"data":{{"keys":["{}"]}}}}"#, "x".repeat(len)).into_bytes()
}

#[tokio::test]
async fn oversized_response_is_refused() {
    let server = MockServer::start().await;
    Mock::given(method("LIST"))
        .and(path("/v1/secrets/metadata/big"))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(list_body_of_size(33 * 1024 * 1024)),
        )
        .mount(&server)
        .await;
    let err = client(&server).list("secrets", "big/").await.unwrap_err();
    assert!(
        matches!(err, VaultError::ResponseTooLarge { .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains("32 MiB"), "{err}");
}

#[tokio::test]
async fn response_under_the_cap_is_read() {
    let server = MockServer::start().await;
    Mock::given(method("LIST"))
        .and(path("/v1/secrets/metadata/ok"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(list_body_of_size(1024 * 1024)))
        .mount(&server)
        .await;
    let keys = client(&server).list("secrets", "ok/").await.unwrap();
    assert_eq!(keys[0].len(), 1024 * 1024);
}

#[tokio::test]
async fn oversized_error_body_keeps_the_status() {
    let server = MockServer::start().await;
    let huge = json!({"errors": ["x".repeat(128 * 1024)]});
    for (url, code) in [("denied", 403), ("sealed", 503)] {
        Mock::given(method("LIST"))
            .and(path(format!("/v1/secrets/metadata/{url}")))
            .respond_with(ResponseTemplate::new(code).set_body_json(&huge))
            .mount(&server)
            .await;
    }
    let c = client(&server);
    assert_eq!(
        c.list("secrets", "denied/").await.unwrap_err(),
        VaultError::Forbidden
    );
    assert_eq!(
        c.list("secrets", "sealed/").await.unwrap_err(),
        VaultError::Transient {
            status: 503,
            message: String::new(),
            retry_after: None,
        }
    );
}

#[tokio::test]
async fn looping_key_stops_the_crawl() {
    let server = MockServer::start().await;
    // Every directory holds `a/`: a/, a/a/, a/a/a/, ... without end.
    Mock::given(method("LIST"))
        .and(wiremock::matchers::path_regex(
            r"^/v1/secrets/metadata(/a)*$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"keys": ["a/"]}})))
        .mount(&server)
        .await;
    let err = crawler::crawl(client(&server), plan_at(""), Limits::concurrency(4), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, VaultError::CrawlTooLarge(_)), "{err:?}");
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests.len() <= 70,
        "{} requests for a 64-level cap",
        requests.len()
    );
}
