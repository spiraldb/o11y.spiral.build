//! Generated clients over HTTP, committed PostgreSQL migrations and delegated SDK authority.
use o11y_api::objects::{AlertEvaluationHealth, AlertRuleRevision, AlertRuleSpec};
use o11y_rules::RuleSpec;
use std::slice::from_ref;

use super::metrics_tests::completed_metrics;
use super::*;

fn spec() -> AlertRuleSpec {
    AlertRuleSpec {
        name: "Requests present".into(),
        metric_name: "requests".into(),
        service_name: Some("api".into()),
        query: "requests_total > 0".into(),
        interval_seconds: 15,
        for_seconds: 30,
        is_enabled: true,
    }
}
async fn make_readable_to_nonwriter(fixture: &Fixture) {
    let table = &fixture.named[1].sink.snapshot.destinations[0].table_id;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{table}/versions/{}",
            fixture.versions[1]
        )))
        .and(header("authorization", "Bearer delegate-b"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                parent_version_id: None,
                project_id: PROJECT.into(),
                root_uri: "s3://fixture/root".into(),
                seq_no: 1_u64.into(),
                state: None,
            }),
        )
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
}

#[tokio::test]
async fn alert_crud_retries_and_conflicts_require_current_source_write_authority() {
    let fixture = Fixture::new().await;
    let named = completed_metrics(&fixture).await;
    make_readable_to_nonwriter(&fixture).await;
    let sink = named.sink.snapshot.reference.id;
    let id = AlertRuleId(Uuid::new_v4());
    let create = CreateAlertRuleRequest {
        sink_id: sink.clone(),
        spec: spec(),
    };
    let saved = fixture
        .client
        .create_alert_rule(auth("delegate-a"), id.clone(), create.clone())
        .await
        .unwrap();
    assert_eq!(saved.revision, AlertRuleRevision(1_u64.into()));
    assert_eq!(
        fixture
            .client
            .create_alert_rule(auth("delegate-a"), id.clone(), create.clone())
            .await
            .unwrap(),
        saved
    );
    assert_eq!(
        fixture
            .client
            .get_alert_rule(auth("delegate-b"), id.clone())
            .await
            .unwrap(),
        saved
    );
    let listed = fixture
        .client
        .list_alert_rules(auth("delegate-b"), sink.clone())
        .await
        .unwrap();
    assert_eq!(listed.rules.as_slice(), from_ref(&saved));
    let status = fixture
        .client
        .get_alert_rule_evaluation(auth("delegate-b"), id.clone())
        .await
        .unwrap();
    assert_eq!(status.evaluation.health, AlertEvaluationHealth::Never);
    assert!(status.evaluation.instances.is_empty());
    assert!(status.evaluation.evaluation_time_unix_millis.is_none());
    // Hold every sink slot: denied writes must still be concealed before pressure or CAS.
    let mut permits = Vec::new();
    for _ in 0..4 {
        permits.push(
            fixture
                .backend
                .admission
                .try_acquire(
                    AdmissionKey::new(scope().installation_id, Some(sink.clone())).unwrap(),
                )
                .unwrap(),
        );
    }
    assert_eq!(
        error_status(
            fixture
                .client
                .create_alert_rule(auth("delegate-b"), id.clone(), create)
                .await
        ),
        404
    );
    let edit = UpdateAlertRuleRequest {
        expected_revision: AlertRuleRevision(99_u64.into()),
        spec: spec(),
    };
    assert_eq!(
        error_status(
            fixture
                .client
                .update_alert_rule(auth("delegate-b"), id.clone(), edit.clone())
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .delete_alert_rule(
                    auth("delegate-b"),
                    id.clone(),
                    DeleteAlertRuleRequest {
                        expected_revision: AlertRuleRevision(99_u64.into())
                    }
                )
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .update_alert_rule(auth("delegate-a"), id.clone(), edit.clone())
                .await
        ),
        503
    );
    drop(permits);
    assert_eq!(
        error_status(
            fixture
                .client
                .update_alert_rule(auth("delegate-a"), id.clone(), edit)
                .await
        ),
        409
    );
    let mut replacement = spec();
    replacement.name = "New name starts fresh evaluation".into();
    let update = UpdateAlertRuleRequest {
        expected_revision: saved.revision.clone(),
        spec: replacement,
    };
    let updated = fixture
        .client
        .update_alert_rule(auth("delegate-a"), id.clone(), update.clone())
        .await
        .unwrap();
    assert_eq!(updated.revision, AlertRuleRevision(2_u64.into()));
    assert_eq!(
        fixture
            .client
            .update_alert_rule(auth("delegate-a"), id.clone(), update)
            .await
            .unwrap(),
        updated
    );
    let status = fixture
        .client
        .get_alert_rule_evaluation(auth("delegate-a"), id.clone())
        .await
        .unwrap();
    assert_eq!(status.rule_revision, updated.revision);
    assert_eq!(status.evaluation.health, AlertEvaluationHealth::Never);
    fixture
        .client
        .delete_alert_rule(
            auth("delegate-a"),
            id.clone(),
            DeleteAlertRuleRequest {
                expected_revision: updated.revision,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        error_status(fixture.client.get_alert_rule(auth("delegate-a"), id).await),
        404
    );
    assert!(
        fixture
            .client
            .list_alert_rules(auth("delegate-a"), sink)
            .await
            .unwrap()
            .rules
            .is_empty()
    );
}

#[tokio::test]
async fn alert_ids_and_previews_cannot_reveal_hidden_sources_or_bypass_user_authority() {
    let fixture = Fixture::new().await;
    let named = completed_metrics(&fixture).await;
    let sink = named.sink.snapshot.reference.id;
    let id = AlertRuleId(Uuid::new_v4());
    let mut disabled = spec();
    disabled.is_enabled = false;
    fixture
        .client
        .create_alert_rule(
            auth("delegate-a"),
            id.clone(),
            CreateAlertRuleRequest {
                sink_id: sink.clone(),
                spec: disabled,
            },
        )
        .await
        .unwrap();
    // Source authority is checked before exposing missing operator worker configuration.
    for token in ["delegate-b", "delegate-c"] {
        assert_eq!(
            error_status(fixture.client.get_alert_rule(auth(token), id.clone()).await),
            404
        );
        assert_eq!(
            error_status(
                fixture
                    .client
                    .get_alert_rule_evaluation(auth(token), id.clone())
                    .await
            ),
            404
        );
        assert_eq!(
            error_status(
                fixture
                    .client
                    .preview_alert_rule(
                        auth(token),
                        id.clone(),
                        PreviewAlertRuleRequest {
                            time_unix_millis: 1_i64.into()
                        }
                    )
                    .await
            ),
            404
        );
        assert_eq!(
            error_status(
                fixture
                    .client
                    .query_metric_instant(
                        auth(token),
                        sink.clone(),
                        QueryMetricInstantRequest {
                            metric_name: "requests".into(),
                            service_name: None,
                            query: "vector(0)".into(),
                            time_unix_millis: 1_i64.into()
                        }
                    )
                    .await
            ),
            404
        );
    }
    assert_eq!(
        error_status(
            fixture
                .client
                .preview_alert_rule(
                    auth("delegate-a"),
                    id.clone(),
                    PreviewAlertRuleRequest {
                        time_unix_millis: 1_i64.into()
                    }
                )
                .await
        ),
        503
    );
    let state = fixture
        .client
        .get_alert_rule_evaluation(auth("delegate-a"), id)
        .await
        .unwrap();
    assert_eq!(state.evaluation.health, AlertEvaluationHealth::Never);
    let hidden = AlertRuleId(Uuid::new_v4());
    fixture
        .db
        .installation(scope())
        .rules()
        .create(
            hidden.0,
            fixture.named[0].sink.snapshot.reference.id.0,
            RuleSpec {
                name: "hidden".into(),
                metric_name: "requests".into(),
                service_name: None,
                query: "vector(0)".into(),
                interval_seconds: 15,
                for_seconds: 0,
                is_enabled: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        error_status(
            fixture
                .client
                .create_alert_rule(
                    auth("delegate-a"),
                    hidden,
                    CreateAlertRuleRequest {
                        sink_id: sink.clone(),
                        spec: spec()
                    }
                )
                .await
        ),
        404
    );
}

#[tokio::test]
async fn alert_structural_bounds_do_not_create_partial_definitions() {
    let fixture = Fixture::new().await;
    let named = completed_metrics(&fixture).await;
    let sink = named.sink.snapshot.reference.id;
    for interval in [0, 14, 3601] {
        let mut invalid = spec();
        invalid.interval_seconds = interval;
        assert_eq!(
            error_status(
                fixture
                    .client
                    .create_alert_rule(
                        auth("delegate-a"),
                        AlertRuleId(Uuid::new_v4()),
                        CreateAlertRuleRequest {
                            sink_id: sink.clone(),
                            spec: invalid
                        }
                    )
                    .await
            ),
            400
        );
    }
    assert!(
        fixture
            .client
            .list_alert_rules(auth("delegate-a"), sink)
            .await
            .unwrap()
            .rules
            .is_empty()
    );
}
