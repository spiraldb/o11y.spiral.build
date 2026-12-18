use super::*;
use axum::http::Request as HttpRequest;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest;
use serde_json::json;
use std::{collections::HashMap, ffi::OsString};
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header as matches_header, method, path},
};

const ORIGIN: &str = "https://observability.example";
const RESOURCE: &str = "https://audience.example/stack/";
const TOKEN: &str = "delegated-test-credential";
const TEST_KEY: &str = include_str!("../testdata/application-test-only.jwk.json");

/// The audiences every session token is requested for: the stack API, then ScanDAL.
const SESSION_RESOURCES: [&str; 2] = [RESOURCE, CAPABILITY_AUDIENCE];

/// Every `resource` of a form or query, in order.
fn resources(form: &[u8]) -> Vec<String> {
    url::form_urlencoded::parse(form)
        .filter(|(name, _)| name == "resource")
        .map(|(_, value)| value.into_owned())
        .collect()
}

fn session_app(server: &MockServer) -> Sessions {
    let values: HashMap<_, OsString> = HashMap::from([
        ("O11Y_APP_CLIENT_ID", "client_test".into()),
        ("O11Y_PUBLIC_ORIGIN", ORIGIN.into()),
        ("O11Y_APP_JWK_JSON", TEST_KEY.into()),
        (
            "O11Y_DATABASE_URL",
            "host=127.0.0.1 user=test dbname=test".into(),
        ),
        (
            "O11Y_PLATFORM_AUTH_URL",
            format!("{}/", server.uri()).into(),
        ),
        ("O11Y_PLATFORM_RESOURCE_URL", RESOURCE.into()),
        ("O11Y_PLATFORM_API_URL", server.uri().into()),
    ]);
    let config = RuntimeConfig::read(|k| values.get(k).cloned())
        .unwrap()
        .unwrap();
    Sessions::new(ORIGIN.into(), cookie::Key::generate(), &config).unwrap()
}

fn browser_cookie(response: &Response, name: &str) -> String {
    let raw = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|v| v.starts_with(&format!("{name}=")))
        .unwrap();
    assert!(
        raw.contains("HttpOnly")
            && raw.contains("Secure")
            && raw.contains("Path=/")
            && !raw.contains("Domain=")
    );
    assert!(raw.contains(if name == LOGIN {
        "SameSite=Lax"
    } else {
        "SameSite=Strict"
    }));
    raw.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn cookie_login_api_and_logout_use_the_delegated_identity() {
    let server = MockServer::start().await;
    let identity = json!({"userId":"user_one", "organizationId":"org_one"});
    Mock::given(method("POST")).and(path("/oauth/token")).and(body_string_contains("grant_type=authorization_code")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"token_type":"Bearer", "expires_in":1800,"access_token":TOKEN,"refresh_token":"first-grant","resource":RESOURCE}))).expect(1).mount(&server).await;
    Mock::given(method("POST")).and(path("/oauth/token")).and(body_string_contains("refresh_token=first-grant")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"token_type":"Bearer","access_token":TOKEN,"expires_in":900,"refresh_token":"rotated-grant"}))).expect(1).mount(&server).await;
    Mock::given(method("PUT")).and(path("/api/authorization/credential/verify")).and(matches_header("authorization", format!("Bearer {TOKEN}"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"caller":{"type":"user","user":identity},"delegation":{"clientId":"client_test","user":identity,"scopes":"projects:read"},"browserOrigins":[],"restricted":true,"expiresAt":(now()+1200).to_string()}))).mount(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/apps/user/installation"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"configurationUrl":"https://studio.example/setup"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/organizations/org_one"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id":"org_one","name":"Analytical Engines"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"sub":"user_one","name":"Alex","email":"alex@example.com"})),
        )
        .mount(&server)
        .await;
    let state = session_app(&server);
    // A second session whose grant the issuer will refuse.
    let refused_session = Session {
        marker: Uuid::new_v4(),
        expiry: now() + WEEK,
        user: "user_one".into(),
        organization: "org_one".into(),
    };
    let pair = |h: HeaderValue| h.to_str().unwrap().split(';').next().unwrap().to_owned();
    let refused = format!(
        "{}; {}",
        pair(
            state
                .cookies
                .seal(SESSION, &refused_session, refused_session.expiry)
                .unwrap()
        ),
        pair(
            state
                .cookies
                .seal(
                    &refused_session.grant_cookie(),
                    "ended-grant",
                    refused_session.expiry
                )
                .unwrap()
        ),
    );
    // Exercise sign-in, the session and request binding independently of the app configuration DB.
    let api = Router::new().route("/api/sinks/list", post(|| async { StatusCode::OK }));
    let app = state.router(api);
    let request = |method: Method, path: &str| HttpRequest::builder().method(method).uri(path);
    let anonymous = app
        .clone()
        .oneshot(
            request(Method::GET, "/session")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body_text(anonymous).await).unwrap(),
        json!({"status":"anonymous","projects":[]})
    );
    let cross_site = app
        .clone()
        .oneshot(
            request(Method::POST, "/oauth/cookie/login")
                .header(header::ORIGIN, "https://other.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("returnTo=%2F"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let login = request(Method::POST, "/oauth/cookie/login")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("returnTo=%2Fsinks%2Fone%2Flogs%3Fq%3D1"))
        .unwrap();
    let response = app.clone().oneshot(login).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pending = browser_cookie(&response, LOGIN);
    let location = Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = location.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    // Sign-in returns to the callback the client has registered.
    assert_eq!(params["redirect_uri"], format!("{ORIGIN}/oauth/callback"));
    assert_eq!(
        resources(location.query().unwrap().as_bytes()),
        SESSION_RESOURCES
    );
    assert!(!params.contains_key("prompt"));
    for prompt in ["consent", "select_account"] {
        let asked = app
            .clone()
            .oneshot(
                request(Method::POST, "/oauth/cookie/login")
                    .header(header::ORIGIN, ORIGIN)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("returnTo=%2F&prompt={prompt}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        let location = Url::parse(asked.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let asked: HashMap<_, _> = location.query_pairs().into_owned().collect();
        assert_eq!(asked["prompt"], prompt);
    }
    // appkit's callback path completes sign-in as the registered one does.
    let mut callback = Url::parse(&format!("{ORIGIN}/oauth/cookie/callback")).unwrap();
    callback
        .query_pairs_mut()
        .extend_pairs([("state", params["state"].as_str()), ("code", "test-code")]);
    for issuer in [
        None,
        Some(server.uri()),
        Some("https://other.example".into()),
    ] {
        let mut wrong = callback.clone();
        if let Some(issuer) = issuer {
            wrong.query_pairs_mut().append_pair("iss", &issuer);
        }
        let rejected = app
            .clone()
            .oneshot(
                request(Method::GET, &wrong[url::Position::BeforePath..])
                    .header(header::COOKIE, &pending)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    }
    callback
        .query_pairs_mut()
        .append_pair("iss", &format!("{}/", server.uri()));
    let callback_path = &callback[url::Position::BeforePath..];
    let result = app
        .clone()
        .oneshot(
            request(Method::GET, callback_path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::BAD_REQUEST);
    let response = app
        .clone()
        .oneshot(
            request(Method::GET, callback_path)
                .header(header::COOKIE, pending)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/sinks/one/logs?q=1");
    let anchor = browser_cookie(&response, SESSION);
    let credentials: Vec<_> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split_once('='))
        .map(|(name, _)| name)
        .filter(|name| {
            name.starts_with("__Host-o11y-access-") || name.starts_with("__Host-o11y-grant-")
        })
        .collect();
    let access_name = credentials.iter().find(|n| n.contains("-access-")).unwrap();
    let grant_name = credentials.iter().find(|n| n.contains("-grant-")).unwrap();
    let grant = browser_cookie(&response, grant_name);
    let cookie = format!(
        "{anchor}; {}; {grant}",
        browser_cookie(&response, access_name)
    );
    assert!(!cookie.contains(TOKEN));
    let read = |cookies: &str| {
        request(Method::GET, "/session")
            .header(header::COOKIE, cookies)
            .body(Body::empty())
            .unwrap()
    };
    let status = app.clone().oneshot(read(&cookie)).await.unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body_text(status).await).unwrap(),
        json!({
            "status": "signed-in",
            "user": {"id": "user_one", "name": "Alex", "email": "alex@example.com"},
            "organization": {"id": "org_one", "name": "Analytical Engines"},
            "installation": {"status": "none", "configurationUrl": "https://studio.example/setup"},
            "projects": [],
        })
    );
    // The page's requests carry only the cookie; a write must come from this origin.
    let platform = app
        .clone()
        .oneshot(
            request(Method::GET, "/api/apps/user/installation")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(platform.status(), StatusCode::OK);
    for (origin, expected) in [
        ("https://other.example", StatusCode::FORBIDDEN),
        (ORIGIN, StatusCode::OK),
    ] {
        let write = app
            .clone()
            .oneshot(
                request(Method::POST, "/api/sinks/list")
                    .header(header::COOKIE, &cookie)
                    .header(header::ORIGIN, origin)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(write.status(), expected);
    }
    // An expired access cookie is absent: reading the session renews it from the grant, and a
    // concurrent request of the same session reuses that renewal rather than spending the grant.
    let stale = format!("{anchor}; {grant}");
    let renewed = app.clone().oneshot(read(&stale)).await.unwrap();
    assert_eq!(renewed.status(), StatusCode::OK);
    assert_eq!(
        renewed.headers().get_all(header::SET_COOKIE).iter().count(),
        2
    );
    let rotated_access = browser_cookie(&renewed, access_name);
    let rotated_grant = browser_cookie(&renewed, grant_name);
    let concurrent = app
        .clone()
        .oneshot(
            request(Method::GET, "/api/organizations/org_one")
                .header(header::COOKIE, &stale)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(concurrent.status(), StatusCode::OK);
    let cookie = format!("{anchor}; {rotated_access}; {rotated_grant}");
    // A grant the issuer refuses ends the session: the page is told it has expired.
    for refusal in [
        ResponseTemplate::new(400).set_body_json(json!({"error":"invalid_grant"})),
        ResponseTemplate::new(401).set_body_json(json!({"error":"invalid_client"})),
        ResponseTemplate::new(403).set_body_string("Forbidden"),
    ] {
        let _guard = Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("refresh_token=ended-grant"))
            .respond_with(refusal)
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let ended = app.clone().oneshot(read(&refused)).await.unwrap();
        assert_eq!(ended.status(), StatusCode::OK);
        let cleared: Vec<_> = ended
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|c| c.to_str().unwrap().to_owned())
            .collect();
        assert!(cleared.iter().all(|c| c.contains("Max-Age=0")));
        assert_eq!(cleared.len(), 3);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(ended).await).unwrap(),
            json!({"status":"expired","projects":[]})
        );
    }
    // Sign-out is a same-origin form post: it revokes the grant, clears every cookie and goes home.
    let logout = |origin: &str| {
        request(Method::POST, "/oauth/cookie/logout")
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(logout("https://other.example"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let logout = app.oneshot(logout(ORIGIN)).await.unwrap();
    assert_eq!(logout.status(), StatusCode::SEE_OTHER);
    assert_eq!(logout.headers()[header::LOCATION], "/");
    let cleared = logout.headers().get_all(header::SET_COOKIE);
    assert_eq!(cleared.iter().count(), 3);
    assert!(
        cleared
            .iter()
            .all(|c| c.to_str().unwrap().contains("Max-Age=0"))
    );
    let calls = server.received_requests().await.unwrap();
    let form = |route: &str| -> HashMap<String, String> {
        url::form_urlencoded::parse(&calls.iter().find(|r| r.url.path() == route).unwrap().body)
            .into_owned()
            .collect()
    };
    let exchange = form("/oauth/token");
    assert_eq!(exchange["grant_type"], "authorization_code");
    assert_eq!(
        URL_SAFE_NO_PAD.encode(digest::digest(
            &digest::SHA256,
            exchange["code_verifier"].as_bytes()
        )),
        params["code_challenge"]
    );
    let revoke = form("/oauth/revoke");
    assert_eq!(revoke["token"], "rotated-grant");
    assert_eq!(revoke["token_type_hint"], "refresh_token");
    assert_eq!(exchange["redirect_uri"], params["redirect_uri"]);
    for call in calls
        .iter()
        .filter(|r| matches!(r.url.path(), "/oauth/token" | "/oauth/revoke"))
    {
        let fields: HashMap<_, _> = url::form_urlencoded::parse(&call.body).collect();
        assert_eq!(
            fields.get("client_id").map(|id| id.as_ref()),
            Some("client_test")
        );
        // The code exchange and every refresh ask for both audiences again.
        if call.url.path() == "/oauth/token" {
            assert_eq!(resources(&call.body), SESSION_RESOURCES);
        }
        assert!(!call.headers.contains_key(header::AUTHORIZATION));
        for credential in ["client_assertion", "client_assertion_type", "client_secret"] {
            assert!(!fields.contains_key(credential));
        }
    }
}

#[test]
fn seal_is_bound_to_its_cookie_name_deployment_and_expiry() {
    let mut cookies = Cookies {
        key: cookie::Key::generate(),
        binding: ORIGIN.into(),
    };
    let mut headers = HeaderMap::new();
    let sealed = cookies.seal(SESSION, "sample", now() + 100).unwrap();
    let pair = sealed.to_str().unwrap().split(';').next().unwrap();
    headers.insert(header::COOKIE, HeaderValue::from_str(pair).unwrap());
    assert_eq!(
        cookies.open::<String>(&headers, SESSION).as_deref(),
        Some("sample")
    );
    assert!(cookies.seal(SESSION, "sample", now()).is_none());
    assert!(cookies.seal(SESSION, "sample", now() + WEEK + 2).is_none());
    assert!(cookies.seal(LOGIN, "sample", now() + WEEK).is_none());
    assert!(
        cookies
            .seal(SESSION, "x".repeat(4096), now() + 100)
            .is_none()
    );
    cookies.binding = "another app".into();
    assert!(cookies.open::<String>(&headers, SESSION).is_none());
    cookies.binding = ORIGIN.into();
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&pair.replace(SESSION, LOGIN)).unwrap(),
    );
    assert!(cookies.open::<String>(&headers, LOGIN).is_none());
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("{pair}; {pair}")).unwrap(),
    );
    assert!(cookies.open::<String>(&headers, SESSION).is_none());
}

#[test]
fn cookie_key_accepts_wrapped_base64_and_checks_decoded_size() {
    use base64::engine::general_purpose::STANDARD;
    let encoded = STANDARD.encode([31; 64]);
    let wrapped = format!("{}\r\n{}\n", &encoded[..64], &encoded[64..]);
    assert_eq!(cookie_key(&wrapped).unwrap().master(), &[31; 64]);
    assert!(cookie_key(&STANDARD.encode([31; 63])).is_err());
    assert!(cookie_key(&format!("!{wrapped}")).is_err());
}

#[test]
fn cookie_lookup_ignores_unrelated_bytes_and_rejects_duplicate_session_cookies() {
    let cookies = Cookies {
        key: cookie::Key::generate(),
        binding: ORIGIN.into(),
    };
    let sealed = cookies.seal(SESSION, "session", now() + 100).unwrap();
    let pair = sealed.to_str().unwrap().split(';').next().unwrap();
    let mut headers = HeaderMap::new();
    let mut line = b"language=fran\xe7ais; ".to_vec();
    line.extend_from_slice(pair.as_bytes());
    headers.append(header::COOKIE, HeaderValue::from_bytes(&line).unwrap());
    assert_eq!(
        cookies.open::<String>(&headers, SESSION).as_deref(),
        Some("session")
    );
    let duplicate = [SESSION.as_bytes(), b"=\xff"].concat();
    headers.append(header::COOKIE, HeaderValue::from_bytes(&duplicate).unwrap());
    assert!(cookies.open::<String>(&headers, SESSION).is_none());
}

#[tokio::test]
async fn session_renewal_recovers_after_temporary_token_and_verification_failures() {
    let server = MockServer::start().await;
    let state = session_app(&server);
    let session = Session {
        marker: Uuid::new_v4(),
        expiry: now() + WEEK,
        user: "user_one".into(),
        organization: "org_one".into(),
    };
    let anchor = state
        .cookies
        .seal(SESSION, &session, session.expiry)
        .unwrap();
    let grant = state
        .cookies
        .seal(&session.grant_cookie(), "original", session.expiry)
        .unwrap();
    let pair = |h: &HeaderValue| h.to_str().unwrap().split(';').next().unwrap().to_owned();
    let anchor = pair(&anchor);
    let restore = |grant: &str| {
        HttpRequest::get("/session")
            .header(header::COOKIE, format!("{anchor}; {grant}"))
            .body(Body::empty())
            .unwrap()
    };
    let app = state.router(Router::new());
    for temporary in [
        ResponseTemplate::new(408),
        ResponseTemplate::new(429),
        ResponseTemplate::new(503),
        ResponseTemplate::new(400).set_body_json(json!({"error":"temporarily_unavailable"})),
        ResponseTemplate::new(500).set_body_json(json!({"error":"server_error"})),
    ] {
        let _guard = Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("refresh_token=original"))
            .respond_with(temporary)
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let unavailable = app.clone().oneshot(restore(&pair(&grant))).await.unwrap();
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!unavailable.headers().contains_key(header::SET_COOKIE));
    }
    let rotated = json!({
        "token_type": "Bearer",
        "access_token": "unverified",
        "expires_in": 300,
        "refresh_token": "replacement"
    });
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("refresh_token=original"))
        .respond_with(ResponseTemplate::new(200).set_body_json(rotated))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/authorization/credential/verify"))
        .and(matches_header("authorization", "Bearer unverified"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let unavailable = app.clone().oneshot(restore(&pair(&grant))).await.unwrap();
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        unavailable
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .count(),
        1
    );
    let replacement = browser_cookie(&unavailable, &session.grant_cookie());

    // The issuer returns only an access token. A second read inside the renewal window reuses
    // that renewal rather than spending the grant again.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("refresh_token=replacement"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "token_type":"Bearer", "access_token":TOKEN, "expires_in":300
        })))
        .expect(1)
        .mount(&server)
        .await;
    let identity = json!({"userId":session.user, "organizationId":session.organization});
    let verified = json!({
        "caller": {"type": "user", "user": identity},
        "delegation": {"clientId": "client_test", "user": identity, "scopes": "projects:read"},
        "browserOrigins": [],
        "restricted": true,
        "expiresAt": (now() + 300).to_string()
    });
    Mock::given(path("/api/authorization/credential/verify"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(verified))
        .mount(&server)
        .await;
    Mock::given(path("/api/apps/user/installation"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    for _ in 0..2 {
        let renewed = app.clone().oneshot(restore(&replacement)).await.unwrap();
        assert_eq!(renewed.status(), StatusCode::OK);
        assert_eq!(
            renewed.headers().get_all(header::SET_COOKIE).iter().count(),
            1
        );
        browser_cookie(&renewed, &session.access_cookie());
        let body: Value = serde_json::from_str(&body_text(renewed).await).unwrap();
        assert_eq!(body["status"], "signed-in");
        assert_eq!(body["installation"]["status"], "none");
    }
}

#[tokio::test]
async fn an_active_installation_lists_its_projects_and_a_refused_grant_keeps_the_cookies() {
    let server = MockServer::start().await;
    let state = session_app(&server);
    let session = Session {
        marker: Uuid::new_v4(),
        expiry: now() + WEEK,
        user: "user_one".into(),
        organization: "org_one".into(),
    };
    let pair = |h: HeaderValue| h.to_str().unwrap().split(';').next().unwrap().to_owned();
    let anchor = pair(
        state
            .cookies
            .seal(SESSION, &session, session.expiry)
            .unwrap(),
    );
    let access = |expiry: u64| {
        let token = Access {
            token: TOKEN.into(),
            expiry,
        };
        pair(
            state
                .cookies
                .seal(&session.access_cookie(), token, session.expiry)
                .unwrap(),
        )
    };
    let fresh = format!("{anchor}; {}", access(now() + 1200));
    let grant = pair(
        state
            .cookies
            .seal(&session.grant_cookie(), "rotated-elsewhere", session.expiry)
            .unwrap(),
    );
    Mock::given(method("GET"))
        .and(path("/api/apps/user/installation"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "installation": {
                "id": "inst_one",
                "status": "active",
                "applicationId": "client_test",
                "organizationId": "org_one",
            },
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/apps/user/installations/inst_one/projects/list"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .and(body_string_contains("\"pageSize\":100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "projects": [{"id": "proj_one", "description": "Production"}, {"id": "proj_two"}],
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("refresh_token=rotated-elsewhere"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":"invalid_grant"})))
        .mount(&server)
        .await;
    let app = state.router(Router::new());
    let read = |cookies: &str, uri: &str| {
        HttpRequest::get(uri)
            .header(header::COOKIE, cookies)
            .body(Body::empty())
            .unwrap()
    };
    let status = app.clone().oneshot(read(&fresh, "/session")).await.unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let body: Value = serde_json::from_str(&body_text(status).await).unwrap();
    assert_eq!(body["installation"], json!({"status": "active"}));
    assert_eq!(
        body["projects"],
        json!([{"id": "proj_one", "isDemo": false}, {"id": "proj_two", "isDemo": false}])
    );
    // Another replica rotated the grant: an ordinary request is refused but keeps the cookies,
    // so the other replica's answer stands. Only `/session` ends the session.
    let stale = format!("{anchor}; {grant}");
    let refused = app
        .clone()
        .oneshot(read(&stale, "/api/organizations/org_one"))
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(refused.headers().get(header::SET_COOKIE).is_none());
    let ended = app.clone().oneshot(read(&stale, "/session")).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&body_text(ended).await).unwrap(),
        json!({"status": "expired", "projects": []})
    );
    // Without a grant, a session whose access token has expired gets no token at all.
    let anchor_only = app
        .oneshot(read(&anchor, "/api/organizations/org_one"))
        .await
        .unwrap();
    assert_eq!(anchor_only.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_connection_failure_before_the_exchange_is_retryable() {
    let server = MockServer::start().await;
    let mut app = session_app(&server);
    // Reserve a loopback port without listening so the connection is refused before dispatch.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    app.issuer = format!("http://{}", socket.local_addr().unwrap());
    let result = app
        .request_tokens(OAuth2Grant::RefreshToken {
            refresh_token: "original".into(),
        })
        .await;
    assert!(matches!(result, Err(StatusCode::SERVICE_UNAVAILABLE)));
}

#[tokio::test]
async fn renewal_retires_a_grant_when_its_rotation_outcome_is_unknown() {
    let server = MockServer::start().await;
    let app = session_app(&server);
    let session = Session {
        marker: Uuid::new_v4(),
        expiry: now() + WEEK,
        user: "user_one".into(),
        organization: "org_one".into(),
    };
    for response in [
        ResponseTemplate::new(502),
        ResponseTemplate::new(504),
        ResponseTemplate::new(200).set_body_string("{"),
    ] {
        let _guard = Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(response)
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let failed = renew(&app, &session, "original".into())
            .await
            .err()
            .unwrap()
            .response(&session);
        assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
        let clearing = failed.headers().get_all(header::SET_COOKIE);
        assert_eq!(clearing.iter().count(), 2);
        assert!(
            clearing
                .iter()
                .all(|cookie| cookie.to_str().unwrap().contains("Max-Age=0"))
        );
    }
}

#[test]
fn sign_in_returns_to_any_page_of_this_origin_but_the_oauth_routes() {
    let origin = "https://o11y.example";
    let ingest = "/ingest-setup?request_id=00000000-0000-4000-8000-000000000001&state=x";
    assert_eq!(return_path(origin, ingest), ingest);
    assert_eq!(
        return_path(origin, "/project-sinks/p/t/logs?q=1"),
        "/project-sinks/p/t/logs?q=1"
    );
    for refused in [
        "/oauth/cookie/logout",
        "//evil.example/",
        "https://evil.example/",
        "x",
    ] {
        assert_eq!(return_path(origin, refused), "/", "{refused}");
    }
}

/// A Sessions whose ScanDAL and stack API are `server`, and the Cookie header of a signed-in
/// browser.
fn relay_app(scandal: &str, server: &MockServer) -> (Router, String) {
    let values: HashMap<_, OsString> = HashMap::from([
        ("O11Y_APP_CLIENT_ID", "client_test".into()),
        ("O11Y_PUBLIC_ORIGIN", ORIGIN.into()),
        ("O11Y_APP_JWK_JSON", TEST_KEY.into()),
        (
            "O11Y_DATABASE_URL",
            "host=127.0.0.1 user=test dbname=test".into(),
        ),
        (
            "O11Y_PLATFORM_AUTH_URL",
            format!("{}/", server.uri()).into(),
        ),
        ("O11Y_PLATFORM_API_URL", server.uri().into()),
        ("O11Y_SCANDAL_URL", scandal.into()),
    ]);
    let config = RuntimeConfig::read(|k| values.get(k).cloned())
        .unwrap()
        .unwrap();
    let app = Sessions::new(ORIGIN.into(), cookie::Key::generate(), &config).unwrap();
    let session = Session {
        marker: Uuid::new_v4(),
        expiry: now() + 600,
        user: "user_one".into(),
        organization: "org_one".into(),
    };
    let pair = |value: HeaderValue| {
        value
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let access = Access {
        token: TOKEN.into(),
        expiry: now() + 600,
    };
    let cookie = [
        pair(app.cookies.seal(SESSION, &session, session.expiry).unwrap()),
        pair(
            app.cookies
                .seal(&session.access_cookie(), access, session.expiry)
                .unwrap(),
        ),
    ]
    .join("; ");
    (app.router(Router::new()), cookie)
}

async fn body_text(response: Response) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn relays_scandal_reads_with_the_session_token_only() {
    let server = MockServer::start().await;
    let (app, cookie) = relay_app(&format!("{}/scandal", server.uri()), &server);
    Mock::given(method("POST"))
        .and(path("/scandal/scans/merge-agg"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .and(matches_header("scandal-request", "{\"aggregate\":{}}"))
        .and(matches_header(
            "content-type",
            "application/vnd.apache.arrow.stream",
        ))
        .and(body_string_contains("arrow-bytes"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "upstream=1")
                .set_body_raw("merged", "application/vnd.apache.arrow.stream"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/scandal/scans/plan"))
        .respond_with(
            ResponseTemplate::new(503)
                .insert_header("retry-after", "2")
                .set_body_raw("{\"error\":\"unavailable\"}", "application/json"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let post = |path: &str| {
        HttpRequest::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, ORIGIN)
    };
    let merged = app
        .clone()
        .oneshot(
            post("/api/scandal/scans/merge-agg")
                .header(header::CONTENT_TYPE, "application/vnd.apache.arrow.stream")
                .header("scandal-request", "{\"aggregate\":{}}")
                .header("x-forwarded-for", "203.0.113.1")
                .body(Body::from("arrow-bytes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(merged.status(), StatusCode::OK);
    assert_eq!(
        merged.headers()[header::CONTENT_TYPE],
        "application/vnd.apache.arrow.stream"
    );
    assert!(!merged.headers().contains_key(header::SET_COOKIE));
    assert_eq!(body_text(merged).await, "merged");
    // ScanDAL's own status, backoff and error body pass through unchanged.
    let refused = app
        .clone()
        .oneshot(
            post("/api/scandal/scans/plan")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers()[header::RETRY_AFTER], "2");
    assert_eq!(body_text(refused).await, "{\"error\":\"unavailable\"}");

    let calls = server.received_requests().await.unwrap();
    assert_eq!(calls.len(), 2);
    for call in &calls {
        let mut names: Vec<_> = call.headers.keys().map(|name| name.as_str()).collect();
        names.sort_unstable();
        // Only the session's bearer and the request's own content headers reach ScanDAL; the
        // browser's cookies and other headers never do.
        assert!(
            names.iter().all(|name| [
                "accept",
                "accept-encoding",
                "authorization",
                "content-length",
                "content-type",
                "host",
                "scandal-request",
            ]
            .contains(name)),
            "{names:?}"
        );
    }
}

#[tokio::test]
async fn relay_refuses_other_operations_and_unbound_requests_before_any_upstream_call() {
    let server = MockServer::start().await;
    let (app, cookie) = relay_app(&format!("{}/scandal", server.uri()), &server);
    let send = |method: Method, path: &str, page: bool, bearer: bool| {
        let mut request = HttpRequest::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &cookie);
        if page {
            request = request.header(header::ORIGIN, ORIGIN);
        }
        if bearer {
            request = request.header(header::AUTHORIZATION, "Bearer browser-token");
        }
        app.clone().oneshot(request.body(Body::from("{}")).unwrap())
    };
    for (method, path) in [
        (Method::POST, "/api/scandal/writes/append"),
        (Method::POST, "/api/scandal/blobs/read"),
        (Method::POST, "/api/scandal/scans/take"),
        (Method::GET, "/api/scandal/scans/plan"),
        (Method::POST, "/api/scandal/scans/plan/../../writes/append"),
        (
            Method::POST,
            "/api/catalog/projects/p/commits/c/namespace/resolve-batch",
        ),
        (Method::POST, "/api/catalog/projects/p/branches/by-name"),
        (Method::GET, "/api/catalog/projects/../branches/by-name"),
        (Method::GET, "/api/catalog/projects/a/b/branches/by-name"),
    ] {
        let response = send(method.clone(), path, true, false).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
    // A cross-site write and a browser-supplied bearer are refused as on every other
    // cookie-authenticated route.
    let foreign = send(Method::POST, "/api/scandal/scans/plan", false, false)
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let bearer = send(Method::POST, "/api/scandal/scans/plan", true, true)
        .await
        .unwrap();
    assert_eq!(bearer.status(), StatusCode::BAD_REQUEST);
    let signed_out = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/api/scandal/scans/plan")
                .header(header::ORIGIN, ORIGIN)
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::UNAUTHORIZED);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn relays_the_catalog_reads_that_resolve_a_table() {
    let server = MockServer::start().await;
    let (app, cookie) = relay_app(&format!("{}/scandal", server.uri()), &server);
    Mock::given(method("GET"))
        .and(path("/api/catalog/projects/proj_one/branches/by-name"))
        .and(wiremock::matchers::query_param("name", "main"))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"branchId":"b"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/api/catalog/projects/proj_one/commits/c1/namespace/resolve",
        ))
        .and(matches_header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"resource":null})))
        .expect(1)
        .mount(&server)
        .await;
    let branch = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri("/api/catalog/projects/proj_one/branches/by-name?name=main")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(branch.status(), StatusCode::OK);
    assert_eq!(body_text(branch).await, "{\"branchId\":\"b\"}");
    let resolved = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/api/catalog/projects/proj_one/commits/c1/namespace/resolve")
                .header(header::COOKIE, &cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{\"path\":[\"logs\"]}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolved.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_unreachable_scandal_answers_unavailable() {
    let server = MockServer::start().await;
    // Nothing listens on the discard port of loopback.
    let (app, cookie) = relay_app("http://127.0.0.1:9", &server);
    let response = app
        .oneshot(
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/api/scandal/scans/read")
                .header(header::COOKIE, &cookie)
                .header(header::ORIGIN, ORIGIN)
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}
