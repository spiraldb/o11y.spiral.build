use serde_json::Value;
use url::form_urlencoded;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const PROJECT: &str = "proj_0123456789abcdef";

async fn issuer(response: ResponseTemplate) -> (MockServer, QueryCredentials) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(response)
        .mount(&server)
        .await;
    let credentials = QueryCredentials::new(
        reqwest::Client::new(),
        &format!("{}/", server.uri()),
        "https://api.example.test/",
        "https://scandal.example.test",
    );
    (server, credentials)
}

fn issued(expires_in: u64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "access_token": "narrowed",
        "token_type": "Bearer",
        "expires_in": expires_in,
        "issued_token_type": ACCESS_TOKEN_TYPE,
    }))
}

fn bearer() -> AuthHeader {
    AuthHeader::new("Bearer session-access")
}

#[tokio::test]
async fn exchange_narrows_audiences_scopes_project_and_lifetime() {
    let (server, credentials) = issuer(issued(3600)).await;
    let credential = credentials.issue(&bearer(), PROJECT).await.unwrap();
    assert_eq!(credential.access_token, "narrowed");
    // The issuer may grant up to the subject's remaining life; the app keeps ten minutes.
    assert_eq!(credential.expires_in_seconds, 600);
    assert_eq!(credential.api_url, "https://api.example.test");
    assert_eq!(credential.scandal_url, "https://scandal.example.test");

    let requests = server.received_requests().await.unwrap();
    let form: Vec<(String, String)> = form_urlencoded::parse(&requests[0].body)
        .into_owned()
        .collect();
    let values = |name: &str| -> Vec<&str> {
        form.iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    };
    assert_eq!(values("grant_type"), [GRANT_TYPE]);
    assert_eq!(values("subject_token"), ["session-access"]);
    assert_eq!(values("subject_token_type"), [ACCESS_TOKEN_TYPE]);
    assert_eq!(
        values("resource"),
        [CAPABILITY_AUDIENCE, "https://api.example.test"]
    );
    assert_eq!(values("scope"), ["catalog:read tables:read"]);
    // No client credential or grant is sent: the subject token is the credential.
    assert!(values("client_secret").is_empty() && values("refresh_token").is_empty());
    let details: Value = serde_json::from_str(values("authorization_details")[0]).unwrap();
    assert_eq!(details[0]["type"], "spiral:access");
    assert_eq!(
        details[0]["restrictions"],
        serde_json::json!([[{ "resource_id": PROJECT, "scopes": ["catalog:read", "tables:read"] }]])
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let not_after = details[0]["not_after"].as_u64().unwrap();
    assert!(not_after > now && not_after <= now + 600);
}

#[tokio::test]
async fn issuer_lifetime_below_ten_minutes_is_kept() {
    let (_server, credentials) = issuer(issued(300)).await;
    let credential = credentials.issue(&bearer(), PROJECT).await.unwrap();
    assert_eq!(credential.expires_in_seconds, 300);
}

#[tokio::test]
async fn refused_or_nearly_expired_subjects_ask_the_session_to_renew() {
    for response in [
        ResponseTemplate::new(400).set_body_json(serde_json::json!({"error": "invalid_request"})),
        ResponseTemplate::new(401),
        issued(30),
    ] {
        let (_server, credentials) = issuer(response).await;
        assert_eq!(
            credentials.issue(&bearer(), PROJECT).await.unwrap_err(),
            O11yError::Unauthenticated {}
        );
    }
}

#[tokio::test]
async fn issuer_failures_and_malformed_answers_are_unavailable() {
    for response in [
        ResponseTemplate::new(503),
        ResponseTemplate::new(200).set_body_string("not json"),
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "narrowed", "token_type": "Bearer"
        })),
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "narrowed", "token_type": "DPoP", "expires_in": 600
        })),
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "", "token_type": "Bearer", "expires_in": 600
        })),
    ] {
        let (_server, credentials) = issuer(response).await;
        assert_eq!(
            credentials.issue(&bearer(), PROJECT).await.unwrap_err(),
            O11yError::Unavailable {}
        );
    }
}

#[tokio::test]
async fn non_bearer_callers_are_refused_before_any_exchange() {
    let (server, credentials) = issuer(issued(600)).await;
    for header in ["Basic abc", "Bearer ", ""] {
        assert_eq!(
            credentials
                .issue(&AuthHeader::new(header), PROJECT)
                .await
                .unwrap_err(),
            O11yError::Unauthenticated {}
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
