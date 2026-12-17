use super::*;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, method, path, query_param},
};

const TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9.";

fn policy() -> Value {
    json!({"readerWorkload":"work_reader","routes":[
        {"project":"project_a","sink":"a0bc","workload":"work_a","signals":["logs"],"keyIds":["current","next"]}
    ]})
}

#[test]
fn rejects_ambiguous_or_unbounded_authority() {
    let mut p = policy();
    assert!(Config::parse(&p.to_string()).is_some());
    for (field, bad) in [
        ("project", json!("../other")),
        ("workload", json!("work_reader")),
        ("sink", json!("A0bc")),
        ("signals", json!(["unknown"])),
        ("signals", json!(["logs", "logs"])),
        ("keyIds", json!([])),
        ("keyIds", json!(["a", "a"])),
        ("keys", json!([])),
    ] {
        let mut invalid = p.clone();
        invalid["routes"][0][field] = bad;
        assert!(Config::parse(&invalid.to_string()).is_none(), "{field}");
    }
    p["routes"] = json!([p["routes"][0], p["routes"][0]]);
    p["routes"][1]["workload"] = json!("work_b");
    assert!(Config::parse(&p.to_string()).is_none());
    p["routes"][1]["project"] = json!("project_b");
    assert!(Config::parse(&p.to_string()).is_some());
    p["routes"][1]["workload"] = json!("work_a");
    assert!(Config::parse(&p.to_string()).is_none());
}

fn forwarder(server: &MockServer) -> Forwarder {
    Forwarder::new(
        Config::parse(&policy().to_string()).unwrap(),
        reqwest::Client::new().into(),
        &server.uri(),
        server.uri(),
        "https://api.example.test".into(),
    )
    .unwrap()
}

async fn exchange(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("client_id=work_reader"))
        .and(body_string_contains("assertion=worker-oidc"))
        .and(body_string_contains(
            "resource=https%3A%2F%2Fapi.example.test",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token":TOKEN,"token_type":"Bearer","expires_in":3600
        })))
        .expect(1)
        .mount(server)
        .await;
}

fn read(path_: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(path_))
        .and(header("authorization", format!("Bearer {TOKEN}")))
}

fn producer(project: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"id":"work_a","projectId":project,
        "revision":"1","audiences":{"type":"all","all":{}}}))
}

fn key(kid: &str) -> Value {
    json!({"workloadId":"work_a","kid":kid,"jwk":{
        "kty":"EC","crv":"P-256","kid":kid,"alg":"ES256","extra":"never return",
        "x":"axfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpY",
        "y":"T-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU"
    }})
}

#[tokio::test]
async fn exchanges_only_for_reader_and_filters_paginated_public_keys() {
    let server = MockServer::start().await;
    exchange(&server).await;
    read("/api/workloads/work_a")
        .respond_with(producer("project_a"))
        .expect(1)
        .mount(&server)
        .await;
    let mut private = key("next");
    private["jwk"]["d"] = json!("secret");
    let mut wrong = key("next");
    wrong["workloadId"] = json!("work_other");
    read("/api/workloads/work_a/keys")
        .and(query_param("pageToken", "second"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items":[key("current")]})))
        .expect(1)
        .with_priority(1)
        .mount(&server)
        .await;
    read("/api/workloads/work_a/keys")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items":[key("unapproved"),private,wrong],"nextPageToken":"second"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let settings = forwarder(&server)
        .settings("Bearer worker-oidc".into())
        .await
        .unwrap();
    let mut public = key("current")["jwk"].clone();
    public.as_object_mut().unwrap().remove("extra");
    assert_eq!(
        serde_json::to_value(settings).unwrap(),
        json!({"routes":[{
            "project":"project_a","sink":"a0bc","workload":"work_a","signals":["logs"],"keys":[public]
        }]})
    );
}

#[tokio::test]
async fn denies_invalid_assertions_before_loading_any_routes() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":"invalid_grant"})))
        .expect(1)
        .mount(&server)
        .await;
    let app = forwarder(&server);
    for value in [
        "Bearer ",
        "Basic invalid",
        "Bearer two tokens",
        "Bearer invalid",
    ] {
        assert!(matches!(
            app.settings(value.into()).await,
            Err(O11yError::Unauthenticated {})
        ));
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn removes_inaccessible_or_mismatched_producers_and_fails_closed_on_outage() {
    for (response, unavailable) in [
        (producer("project_b"), false),
        (ResponseTemplate::new(404), false),
        (ResponseTemplate::new(403), false),
        (ResponseTemplate::new(503), true),
    ] {
        let server = MockServer::start().await;
        exchange(&server).await;
        read("/api/workloads/work_a")
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        let result = forwarder(&server)
            .settings("Bearer worker-oidc".into())
            .await;
        if unavailable {
            assert!(matches!(result, Err(O11yError::Unavailable {})));
        } else {
            assert!(result.unwrap().routes.is_empty());
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn removing_the_last_approved_key_drops_the_route() {
    let server = MockServer::start().await;
    exchange(&server).await;
    read("/api/workloads/work_a")
        .respond_with(producer("project_a"))
        .expect(1)
        .mount(&server)
        .await;
    read("/api/workloads/work_a/keys")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items":[key("unapproved")]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let settings = forwarder(&server)
        .settings("Bearer worker-oidc".into())
        .await
        .unwrap();
    assert!(settings.routes.is_empty());
}

#[tokio::test]
async fn omits_off_curve_p256_keys_without_breaking_valid_keys() {
    let server = MockServer::start().await;
    exchange(&server).await;
    read("/api/workloads/work_a")
        .respond_with(producer("project_a"))
        .expect(1)
        .mount(&server)
        .await;
    let mut off_curve = key("next");
    off_curve["jwk"]["x"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    off_curve["jwk"]["y"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    read("/api/workloads/work_a/keys")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items":[off_curve, key("current")]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let settings = forwarder(&server)
        .settings("Bearer worker-oidc".into())
        .await
        .unwrap();
    assert_eq!(settings.routes.len(), 1);
    assert_eq!(settings.routes[0].keys.len(), 1);
    assert_eq!(settings.routes[0].keys[0].kid, "current");
}

#[test]
fn rejects_invalid_issuer_or_empty_resource_at_construction() {
    let config = Config::parse(&policy().to_string()).unwrap();
    assert!(
        Forwarder::new(
            config,
            reqwest::Client::new().into(),
            "https://api.example.test",
            "not-a-url".into(),
            "https://api.example.test".into(),
        )
        .is_err()
    );
}
