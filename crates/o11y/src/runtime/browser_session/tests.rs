use super::*;
use axum::http::Request as HttpRequest;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest;
use serde_json::{Value, json};
use std::{collections::HashMap, ffi::OsString};
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header as matches_header, method, path},
};

const ORIGIN: &str = "https://observability.example";
const TOKEN: &str = "delegated-test-credential";
const TEST_KEY: &str = include_str!("../testdata/application-test-only.jwk.json");

fn session_app(server: &MockServer) -> Sessions {
    let values: HashMap<_, OsString> = HashMap::from([
        ("O11Y_APP_CLIENT_ID", "client_test".into()),
        ("O11Y_PUBLIC_ORIGIN", ORIGIN.into()),
        ("O11Y_APP_JWK_JSON", TEST_KEY.into()),
        (
            "O11Y_DATABASE_URL",
            "host=127.0.0.1 user=test dbname=test".into(),
        ),
        ("O11Y_PLATFORM_AUTH_URL", server.uri().into()),
        ("O11Y_PLATFORM_API_URL", server.uri().into()),
    ]);
    let config = RuntimeConfig::read(|k| values.get(k).cloned())
        .unwrap()
        .unwrap();
    Sessions::new(ORIGIN.into(), cookie::Key::generate(), &config, TEST_KEY).unwrap()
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
    Mock::given(method("POST")).and(path("/oauth/token")).and(body_string_contains("grant_type=authorization_code")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"token_type":"Bearer", "expires_in":1800,"access_token":TOKEN,"refresh_token":"first-grant","resource":server.uri()}))).expect(1).mount(&server).await;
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
    Mock::given(method("POST"))
        .and(path("/oauth/revoke"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let state = session_app(&server);
    // Exercise identity bootstrap and request binding independently of the app configuration DB.
    let api = Router::new().route(
        SESSION_PATH,
        get(|| async { StatusCode::OK })
            .post(|| async { StatusCode::OK })
            .delete(|| async { StatusCode::SERVICE_UNAVAILABLE }),
    );
    let app = state.router(api);
    let request = |method: Method, path: &str| HttpRequest::builder().method(method).uri(path);
    let login = request(Method::POST, "/oauth/cookie/login")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("returnTo=%2Fsetup"))
        .unwrap();
    let response = app.clone().oneshot(login).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let pending = browser_cookie(&response, LOGIN);
    let location = Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    let params: HashMap<_, _> = location.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    let mut callback = Url::parse(&format!("{ORIGIN}/oauth/cookie/callback")).unwrap();
    callback.query_pairs_mut().extend_pairs([
        ("iss", server.uri().as_str()),
        ("state", &params["state"]),
        ("code", "test-code"),
    ]);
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
    assert_eq!(response.headers()[header::LOCATION], "/setup");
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
    let status = app
        .clone()
        .oneshot(
            request(Method::GET, SESSION_PATH)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let marker = &status.headers()[MARKER];
    let expiry: u64 = status.headers()["x-o11y-session-expiry"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((now() + WEEK - 5..=now() + WEEK).contains(&expiry));
    for (expected, origin, marker) in [
        (
            StatusCode::FORBIDDEN,
            "https://other.example",
            marker.to_str().unwrap(),
        ),
        (StatusCode::UNAUTHORIZED, ORIGIN, "stale-tab"),
    ] {
        let response = app
            .clone()
            .oneshot(
                request(Method::DELETE, SESSION_PATH)
                    .header(header::COOKIE, &cookie)
                    .header(header::ORIGIN, origin)
                    .header(MARKER, marker)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let platform = app
        .clone()
        .oneshot(
            request(Method::GET, "/api/apps/user/installation")
                .header(header::COOKIE, &cookie)
                .header(MARKER, marker)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(platform.status(), StatusCode::OK);
    // An expired access cookie is absent. Only an explicit same-origin restore may spend the grant.
    let stale = format!("{anchor}; {grant}");
    let denied = app
        .clone()
        .oneshot(
            request(Method::GET, SESSION_PATH)
                .header(header::COOKIE, &stale)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let restore = |cookies: &str, origin: &str| {
        request(Method::POST, SESSION_PATH)
            .header(header::COOKIE, cookies)
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(restore(&stale, "https://other.example"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let renewed = app.clone().oneshot(restore(&stale, ORIGIN)).await.unwrap();
    assert_eq!(renewed.status(), StatusCode::OK);
    assert_eq!(
        renewed.headers()["x-o11y-session-expiry"],
        status.headers()["x-o11y-session-expiry"]
    );
    assert_eq!(
        renewed.headers().get_all(header::SET_COOKIE).iter().count(),
        2
    );
    let cookie = format!(
        "{anchor}; {}; {}",
        browser_cookie(&renewed, access_name),
        browser_cookie(&renewed, grant_name)
    );
    // A queued second tab now sees the rotated pair and never submits the old grant.
    let second = app.clone().oneshot(restore(&cookie, ORIGIN)).await.unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    assert!(second.headers().get(header::SET_COOKIE).is_none());
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("refresh_token=rotated-grant"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":"invalid_grant"})))
        .expect(1)
        .mount(&server)
        .await;
    let rotated_grant = browser_cookie(&renewed, grant_name);
    let rejected = app
        .clone()
        .oneshot(restore(&format!("{anchor}; {rotated_grant}"), ORIGIN))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    assert!(
        rejected
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|c| c.to_str().unwrap().contains("Max-Age=0"))
    );
    // A late refresh response contains credential cookies only. They cannot recreate a logged-out session.
    let orphan = format!("{}; {rotated_grant}", browser_cookie(&renewed, access_name));
    assert_eq!(
        app.clone()
            .oneshot(restore(&orphan, ORIGIN))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let logout = app
        .oneshot(
            request(Method::DELETE, SESSION_PATH)
                .header(header::COOKIE, &cookie)
                .header(header::ORIGIN, ORIGIN)
                .header(MARKER, marker)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);
    assert!(
        logout
            .headers()
            .get_all(header::SET_COOKIE)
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
    assert_eq!(exchange["resource"], server.uri());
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
    assert_ne!(exchange["client_assertion"], revoke["client_assertion"]);
    let registered = josekit::jwk::Jwk::from_bytes(TEST_KEY).unwrap();
    let public = registered.to_public_key().unwrap();
    let verifier = josekit::jws::RS256.verifier_from_jwk(&public).unwrap();
    for form in [exchange, revoke] {
        let (payload, header) =
            josekit::jws::deserialize_compact(&form["client_assertion"], &verifier).unwrap();
        assert_eq!(header.key_id(), registered.key_id());
        let claims: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(claims["aud"], format!("{}/oauth/token", server.uri()));
        assert_eq!(claims["sub"], "client_test");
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
