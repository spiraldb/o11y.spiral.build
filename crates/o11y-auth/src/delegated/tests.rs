use super::*;
use spiral::api::apps::objects::{InstallationSummary, UserInstallation};
use spiral::api::authorization::objects::{
    CallerApplicationIdentity, CallerWorkloadIdentity, DelegatedUserInfo, PermissionBatch,
    PermissionDecision, VerifiedCredentialInfo,
};
use spiral::api::tables::objects::ReadVersionResponse;
use uuid::Uuid;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const TOKEN: &str = "delegated-test-credential";
fn user() -> CallerUserIdentity {
    CallerUserIdentity {
        user_id: "user_test".into(),
        organization_id: "org_test".into(),
    }
}
fn verification() -> VerifiedCredentialInfo {
    VerifiedCredentialInfo {
        actor: None,
        browser_origins: vec![],
        client_id: None,
        caller: VerifiedCaller::User(user()),
        delegation: Some(DelegatedUserInfo {
            actor: None,
            client_id: "client_o11y".into(),
            scopes: "projects:read tables:read tables:write".into(),
            user: user(),
        }),
        expires_at: (now().unwrap() / 1_000_000_000 + 300).into(),
        restricted: true,
    }
}
fn discovery(server: &MockServer) -> UserInstallation {
    UserInstallation {
        configuration_url: Some("https://studio.example/org/apps?tab=setup".into()),
        installation: Some(InstallationSummary {
            api_url: server.uri(),
            application_id: "client_o11y".into(),
            approved_all_projects: Some(false),
            approved_scopes: vec!["tables:read".into()],
            id: "inst_test".into(),
            organization_id: "org_test".into(),
            requested_scopes: vec![],
            status: InstallationStatus::Active,
        }),
    }
}
fn authenticator(server: &MockServer) -> DelegatedAuthenticator {
    DelegatedAuthenticator::new(
        ClientId::from("client_o11y"),
        Url::parse(&server.uri()).unwrap(),
        Url::parse(&server.uri()).unwrap(),
        Some(Url::parse("https://scandal.example").unwrap()),
    )
    .unwrap()
}
async fn mount_verification(server: &MockServer, value: VerifiedCredentialInfo) {
    Mock::given(method("PUT"))
        .and(path("/api/authorization/credential/verify"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(value))
        .mount(server)
        .await;
}
async fn mount_discovery(server: &MockServer, value: UserInstallation) {
    Mock::given(method("GET"))
        .and(path("/api/apps/user/installation"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(value))
        .mount(server)
        .await;
}
async fn context(server: &MockServer) -> DelegatedContext {
    mount_verification(server, verification()).await;
    mount_discovery(server, discovery(server)).await;
    authenticator(server)
        .authenticate(&AuthHeader::new(format!("Bearer {TOKEN}")))
        .await
        .unwrap()
}

#[tokio::test]
async fn retains_exact_incoming_identity_and_client_without_fallback() {
    let server = MockServer::start().await;
    let ctx = context(&server).await;
    assert_eq!(ctx.user_id(), UserId::from("user_test"));
    assert_eq!(ctx.organization_id(), OrgId::from("org_test"));
    assert_eq!(
        ctx.require_installation().unwrap().installation_id,
        ClientId::from("inst_test")
    );
    // An ordinary follow-up SDK call must use this request's bearer credential too.
    Mock::given(method("PUT"))
        .and(path("/api/authorization/permissions/check"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(PermissionBatch {
            caller: VerifiedCaller::User(user()),
            decisions: vec![],
        }))
        .expect(1)
        .mount(&server)
        .await;
    ctx.client()
        .unwrap()
        .authorization()
        .check_permissions(PermissionBatchRequest {
            permission: "table:read".into(),
            resource_ids: vec![],
        })
        .await
        .unwrap();
    assert_eq!(
        ctx.setup().configuration_url().unwrap().query(),
        Some("tab=setup")
    );
}

#[tokio::test]
async fn missing_requested_and_suspended_installation_are_setup_only() {
    let server = MockServer::start().await;
    for status in [
        None,
        Some(InstallationStatus::Requested),
        Some(InstallationStatus::Suspended),
    ] {
        server.reset().await;
        mount_verification(&server, verification()).await;
        let mut info = discovery(&server);
        if let Some(status) = status {
            info.installation.as_mut().unwrap().status = status;
        } else {
            info.installation = None;
        }
        mount_discovery(&server, info).await;
        let ctx = authenticator(&server)
            .authenticate(&AuthHeader::new(format!("Bearer {TOKEN}")))
            .await
            .unwrap();
        assert_eq!(
            ctx.require_installation(),
            Err(DelegatedAuthError::NotFound)
        );
        assert!(matches!(ctx.client(), Err(DelegatedAuthError::NotFound)));
        assert!(ctx.setup().configuration_url().is_some());
    }
}

#[tokio::test]
async fn denies_workloads_first_party_users_wrong_app_and_changed_identity() {
    let server = MockServer::start().await;
    for mode in 0..7 {
        server.reset().await;
        let mut verified = verification();
        match mode {
            0 => {
                verified.caller = VerifiedCaller::Workload(CallerWorkloadIdentity {
                    workload_id: "work_test".into(),
                })
            }
            1 => {
                verified.caller = VerifiedCaller::Application(CallerApplicationIdentity {
                    application_id: "client_o11y".into(),
                })
            }
            2 => verified.delegation = None,
            3 => verified.delegation.as_mut().unwrap().client_id = "client_other".into(),
            4 => verified.delegation.as_mut().unwrap().user.user_id = "user_other".into(),
            5 => verified.delegation.as_mut().unwrap().user.organization_id = "org_other".into(),
            _ => verified.expires_at = 1_u64.into(),
        }
        mount_verification(&server, verified).await;
        let result = authenticator(&server)
            .authenticate(&AuthHeader::new(format!("Bearer {TOKEN}")))
            .await;
        assert!(matches!(result, Err(DelegatedAuthError::Unauthorized)));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn denies_cross_app_org_or_api_installation_bindings() {
    let server = MockServer::start().await;
    for mode in 0..3 {
        server.reset().await;
        mount_verification(&server, verification()).await;
        let mut info = discovery(&server);
        let inst = info.installation.as_mut().unwrap();
        match mode {
            0 => inst.application_id = "client_other".into(),
            1 => inst.organization_id = "org_other".into(),
            _ => inst.api_url = "https://other.example".into(),
        }
        mount_discovery(&server, info).await;
        assert!(matches!(
            authenticator(&server)
                .authenticate(&AuthHeader::new(format!("Bearer {TOKEN}")))
                .await,
            Err(DelegatedAuthError::NotFound)
        ));
    }
}

#[tokio::test]
async fn resource_auth_derives_project_and_checks_same_delegated_identity() {
    let server = MockServer::start().await;
    let ctx = context(&server).await;
    let table = TableId(Uuid::new_v4());
    let version = VersionId(Uuid::new_v4());
    Mock::given(method("GET"))
        .and(path(format!("/api/tables/{table}/versions/{}", version.0)))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                parent_version_id: None,
                project_id: "derived_project".into(),
                root_uri: "s3://fixture/root".into(),
                seq_no: 1_u64.into(),
                state: None,
            }),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/authorization/permissions/check"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .and(body_json(PermissionBatchRequest {
            permission: "table:write".into(),
            resource_ids: vec!["derived_project".into()],
        }))
        .respond_with(ResponseTemplate::new(200).set_body_json(PermissionBatch {
            caller: VerifiedCaller::User(user()),
            decisions: vec![PermissionDecision { allowed: true }],
        }))
        .expect(1)
        .mount(&server)
        .await;
    let permit = ctx
        .authorize_configuration_write(table.clone(), version)
        .await
        .unwrap();
    assert_eq!(permit.table_id(), &table);
    assert_eq!(permit.project_id().as_str(), "derived_project");
}

#[tokio::test]
async fn metadata_denial_is_concealed_and_prevents_project_probe() {
    let server = MockServer::start().await;
    let ctx = context(&server).await;
    let table = TableId(Uuid::new_v4());
    let version = VersionId(Uuid::new_v4());
    Mock::given(method("GET"))
        .and(path(format!("/api/tables/{table}/versions/{}", version.0)))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    assert_eq!(
        ctx.authorize_configuration_write(table, version)
            .await
            .err(),
        Some(DelegatedAuthError::NotFound)
    );
    assert!(
        !server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path() == "/api/authorization/permissions/check")
    );
}

#[tokio::test]
async fn invalid_headers_or_resource_audience_never_reach_platform() {
    let server = MockServer::start().await;
    let auth = authenticator(&server);
    for header in [
        AuthHeader::new(""),
        AuthHeader::new("Bearer "),
        AuthHeader::new("Basic credential"),
        AuthHeader::new("Bearer bad\nvalue"),
        AuthHeader::new("Bearer app-audience-token").for_resource("https://o11y.example"),
    ] {
        assert!(matches!(
            auth.authenticate(&header).await,
            Err(DelegatedAuthError::Unauthorized)
        ));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn platform_rejection_and_unavailability_are_opaque() {
    let server = MockServer::start().await;
    for status in [401, 404, 503] {
        server.reset().await;
        Mock::given(method("PUT"))
            .and(path("/api/authorization/credential/verify"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_string("credential-bearing upstream diagnostic"),
            )
            .mount(&server)
            .await;
        let expected = match status {
            401 => DelegatedAuthError::Unauthorized,
            404 => DelegatedAuthError::NotFound,
            _ => DelegatedAuthError::Unavailable,
        };
        let error = authenticator(&server)
            .authenticate(&AuthHeader::new(format!("Bearer {TOKEN}")))
            .await
            .err()
            .unwrap();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains(TOKEN));
    }
}

#[tokio::test]
async fn configuration_denials_changed_caller_and_malformed_batch_fail_closed() {
    let server = MockServer::start().await;
    let ctx = context(&server).await;
    let table = TableId(Uuid::new_v4());
    let version = VersionId(Uuid::new_v4());
    for mode in 0..3 {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/tables/{table}/versions/{}", version.0)))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                    parent_version_id: None,
                    project_id: "derived_project".into(),
                    root_uri: "s3://fixture/root".into(),
                    seq_no: 1_u64.into(),
                    state: None,
                }),
            )
            .mount(&server)
            .await;
        let mut caller = user();
        if mode == 1 {
            caller.user_id = "user_other".into();
        }
        let decisions = if mode == 2 {
            vec![]
        } else {
            vec![PermissionDecision { allowed: mode != 0 }]
        };
        Mock::given(method("PUT"))
            .and(path("/api/authorization/permissions/check"))
            .respond_with(ResponseTemplate::new(200).set_body_json(PermissionBatch {
                caller: VerifiedCaller::User(caller),
                decisions,
            }))
            .mount(&server)
            .await;
        let expected = match mode {
            0 => DelegatedAuthError::NotFound,
            1 => DelegatedAuthError::Unauthorized,
            _ => DelegatedAuthError::Unavailable,
        };
        assert_eq!(
            ctx.authorize_configuration_write(table.clone(), version)
                .await
                .err(),
            Some(expected)
        );
    }
}

#[tokio::test]
async fn distinct_incoming_credentials_do_not_share_user_context() {
    let server = MockServer::start().await;
    let auth = authenticator(&server);
    let first = context(&server).await;
    let mut second_verification = verification();
    let mut second_user = user();
    second_user.user_id = "user_second".into();
    second_verification.caller = VerifiedCaller::User(second_user.clone());
    second_verification.delegation.as_mut().unwrap().user = second_user;
    Mock::given(method("PUT"))
        .and(path("/api/authorization/credential/verify"))
        .and(header("authorization", "Bearer second-request-credential"))
        .respond_with(ResponseTemplate::new(200).set_body_json(second_verification))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/apps/user/installation"))
        .and(header("authorization", "Bearer second-request-credential"))
        .respond_with(ResponseTemplate::new(200).set_body_json(discovery(&server)))
        .mount(&server)
        .await;
    let second = auth
        .authenticate(&AuthHeader::new("Bearer second-request-credential"))
        .await
        .unwrap();
    assert_ne!(first.user_id(), second.user_id());
    assert_eq!(
        first.require_installation().unwrap(),
        second.require_installation().unwrap()
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
}

#[tokio::test]
async fn expired_context_cannot_issue_configuration_or_resource_requests() {
    let server = MockServer::start().await;
    let mut ctx = context(&server).await;
    ctx.expires_at_unix_nanos = 1;
    server.reset().await;
    assert!(matches!(
        ctx.client(),
        Err(DelegatedAuthError::Unauthorized)
    ));
    assert_eq!(
        ctx.authorize_configuration_write(TableId(Uuid::new_v4()), VersionId(Uuid::new_v4()))
            .await
            .err(),
        Some(DelegatedAuthError::Unauthorized)
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn bearer_scheme_is_case_insensitive_and_accepts_ascii_space_separator() {
    let server = MockServer::start().await;
    mount_verification(&server, verification()).await;
    mount_discovery(&server, discovery(&server)).await;
    let verifier = authenticator(&server);
    for scheme in ["bearer ", "BEARER  ", "Bearer   "] {
        let ctx = verifier
            .authenticate(&AuthHeader::new(format!("{scheme}{TOKEN}")))
            .await
            .unwrap();
        assert_eq!(
            ctx.require_installation().unwrap().installation_id,
            ClientId::from("inst_test")
        );
    }
}
