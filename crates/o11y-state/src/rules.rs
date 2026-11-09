//! Durable scoped alert definitions and short evaluation leases. Storage is not authorization.
//! Edits reset evaluation state and scheduling; restarts/errors preserve it. Claims resolve a
//! current committed sink snapshot; computation must run outside PostgreSQL transactions.
//! Rule definitions and sink history remain retained after soft deletion. Migration 004 is
//! forward-only: binaries supporting only migrations 001–003 reject its ledger rather than
//! reading unknown state. The cap counts all nondeleted rules, including disabled definitions.
use std::fmt::{self, Debug, Formatter};

use o11y_model::{ClientId, DomainError, InstallationScope, OrgId, Signal, SinkId};
use o11y_rules::{
    EvaluationFailure, EvaluationInput, EvaluationOutcome, EvaluationState, MAX_RULES_PER_SINK,
    RuleDefinition, RuleError, RuleSpec, apply_evaluation,
};
use tokio_postgres::{Client, Row, Transaction};
use uuid::Uuid;

use crate::session::Connections;
use crate::{NamedSink, database_error, decode_row};

const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;
const LEASE_MS: i64 = 60_000;
const MAX_BUSY_INSTALLATIONS: usize = 128;
const DEFINITION_COLUMNS: &str = "r.rule_id, r.sink_id, r.current_revision, d.name, d.metric_name, d.service_name, d.query, d.interval_seconds, d.for_seconds, d.is_enabled";

/// Current scheduling and evaluation health, independent of condition state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleStatus {
    pub rule_revision: u64,
    pub next_evaluation_at_ms: i64,
    pub is_evaluating: bool,
    pub evaluation: EvaluationState,
}

/// Internal scheduler capability. Never expose its lease token as a public API credential.
/// Finalization rechecks every field against the current unexpired database lease.
#[derive(Clone)]
pub struct RuleClaim {
    pub rule: RuleDefinition,
    pub sink: NamedSink,
    pub lease_token: Uuid,
    pub evaluation_time_ms: i64,
    pub missed_slots: u64,
}

impl Debug for RuleClaim {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleClaim")
            .field("rule_id", &self.rule.id)
            .field("revision", &self.rule.revision)
            .field("sink_reference", &self.sink.sink.snapshot.reference)
            .field("evaluation_time_ms", &self.evaluation_time_ms)
            .field("missed_slots", &self.missed_slots)
            .finish_non_exhaustive()
    }
}

/// Installation-scoped rule persistence. The host independently checks current user authority.
#[derive(Clone)]
pub struct PostgresRuleStore {
    connections: Connections,
    scope: InstallationScope,
}
/// Trusted app-wide scheduler; never expose it as a public resource API.
#[derive(Clone)]
pub struct PostgresRuleDirectory {
    connections: Connections,
}
struct StoredRule {
    rule: RuleDefinition,
    owner: InstallationScope,
    deleted: bool,
    next: i64,
    evaluation: EvaluationState,
    token: Option<Uuid>,
    until: Option<i64>,
    scheduled: Option<i64>,
    missed: Option<i64>,
}
impl StoredRule {
    fn status(&self, now: i64) -> RuleStatus {
        RuleStatus {
            rule_revision: self.rule.revision,
            next_evaluation_at_ms: self.next,
            is_evaluating: self.token.is_some() && self.until.is_some_and(|until| until > now),
            evaluation: self.evaluation.clone(),
        }
    }
}
fn invalid_rule(_: RuleError) -> DomainError {
    DomainError::Invalid
}
fn state_bytes(state: &EvaluationState) -> Result<Vec<u8>, DomainError> {
    state.validate().map_err(|_| DomainError::Unavailable)?;
    let bytes = serde_json::to_vec(state).map_err(|_| DomainError::Unavailable)?;
    if bytes.len() > MAX_STATE_BYTES {
        return Err(DomainError::Unavailable);
    }
    Ok(bytes)
}
fn definition(row: &Row) -> Result<RuleDefinition, DomainError> {
    let rule = RuleDefinition {
        id: row.get(0),
        sink_id: row.get(1),
        revision: u64::try_from(row.get::<_, i64>(2)).map_err(|_| DomainError::Unavailable)?,
        spec: RuleSpec {
            name: row.get(3),
            metric_name: row.get(4),
            service_name: row.get(5),
            query: row.get(6),
            interval_seconds: u32::try_from(row.get::<_, i32>(7))
                .map_err(|_| DomainError::Unavailable)?,
            for_seconds: u32::try_from(row.get::<_, i32>(8))
                .map_err(|_| DomainError::Unavailable)?,
            is_enabled: row.get(9),
        },
    };
    rule.validate().map_err(|_| DomainError::Unavailable)?;
    Ok(rule)
}
fn stored(row: &Row) -> Result<StoredRule, DomainError> {
    let rule = definition(row)?;
    let payload: Vec<u8> = row.get(13);
    if row.get::<_, i32>(12) != 1 || payload.len() > MAX_STATE_BYTES {
        return Err(DomainError::Unavailable);
    }
    let evaluation: EvaluationState =
        serde_json::from_slice(&payload).map_err(|_| DomainError::Unavailable)?;
    evaluation
        .validate()
        .map_err(|_| DomainError::Unavailable)?;
    Ok(StoredRule {
        rule,
        owner: InstallationScope {
            organization_id: OrgId::from(row.get::<_, String>(18)),
            installation_id: ClientId::from(row.get::<_, String>(19)),
        },
        deleted: row.get(10),
        next: row.get(11),
        evaluation,
        token: row.get(14),
        until: row.get(15),
        scheduled: row.get(16),
        missed: row.get(17),
    })
}
async fn now(tx: &Transaction<'_>) -> Result<i64, DomainError> {
    Ok(tx
        .query_one(
            "SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint",
            &[],
        )
        .await
        .map_err(database_error)?
        .get(0))
}
async fn begin(client: &mut Client) -> Result<Transaction<'_>, DomainError> {
    let tx = client.transaction().await.map_err(database_error)?;
    tx.batch_execute("SET LOCAL synchronous_commit = on")
        .await
        .map_err(database_error)?;
    Ok(tx)
}
async fn parent(
    tx: &Transaction<'_>,
    id: Uuid,
    scope: Option<&InstallationScope>,
    lock: bool,
) -> Result<NamedSink, DomainError> {
    let org = scope.map(|s| s.organization_id.as_str());
    let inst = scope.map(|s| s.installation_id.as_str());
    let sql = format!(
        "SELECT d.revision,d.codec_version,d.payload,s.organization_id,s.installation_id FROM o11y_state_sinks s JOIN o11y_state_sink_revisions d ON d.sink_id=s.sink_id AND d.revision=s.current_revision WHERE s.sink_id=$1 AND ($2::text IS NULL OR s.organization_id=$2) AND ($3::text IS NULL OR s.installation_id=$3) {}",
        if lock { "FOR UPDATE OF s" } else { "" }
    );
    let row = tx
        .query_opt(&sql, &[&id, &org, &inst])
        .await
        .map_err(database_error)?
        .ok_or(DomainError::NotFound)?;
    let actual = InstallationScope {
        organization_id: OrgId::from(row.get::<_, String>(3)),
        installation_id: ClientId::from(row.get::<_, String>(4)),
    };
    decode_row(&row, &SinkId(id), &actual)
}
async fn read_rule(
    tx: &Transaction<'_>,
    id: Uuid,
    scope: Option<&InstallationScope>,
    lock: bool,
) -> Result<StoredRule, DomainError> {
    let org = scope.map(|s| s.organization_id.as_str());
    let inst = scope.map(|s| s.installation_id.as_str());
    let sql = format!(
        "SELECT {DEFINITION_COLUMNS},r.is_deleted,r.next_evaluation_at_ms,r.evaluation_codec,r.evaluation_payload,r.lease_token,r.lease_until_ms,r.evaluation_time_ms,r.missed_slots,s.organization_id,s.installation_id FROM o11y_state_rules r JOIN o11y_state_sinks s USING(sink_id) JOIN o11y_state_rule_revisions d ON d.rule_id=r.rule_id AND d.revision=r.current_revision WHERE r.rule_id=$1 AND ($2::text IS NULL OR s.organization_id=$2) AND ($3::text IS NULL OR s.installation_id=$3) {}",
        if lock { "FOR UPDATE OF r" } else { "" }
    );
    stored(
        &tx.query_opt(&sql, &[&id, &org, &inst])
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?,
    )
}
struct RuleIdentity {
    rule: RuleDefinition,
    deleted: bool,
}
async fn read_identity(
    tx: &Transaction<'_>,
    id: Uuid,
    scope: &InstallationScope,
    lock: bool,
) -> Result<RuleIdentity, DomainError> {
    let sql = format!(
        "SELECT {DEFINITION_COLUMNS},r.is_deleted FROM o11y_state_rules r JOIN o11y_state_sinks s USING(sink_id) JOIN o11y_state_rule_revisions d ON d.rule_id=r.rule_id AND d.revision=r.current_revision WHERE r.rule_id=$1 AND s.organization_id=$2 AND s.installation_id=$3 {}",
        if lock { "FOR UPDATE OF r" } else { "" }
    );
    let row = tx
        .query_opt(
            &sql,
            &[
                &id,
                &scope.organization_id.as_str(),
                &scope.installation_id.as_str(),
            ],
        )
        .await
        .map_err(database_error)?
        .ok_or(DomainError::NotFound)?;
    Ok(RuleIdentity {
        rule: definition(&row)?,
        deleted: row.get(10),
    })
}

async fn append(tx: &Transaction<'_>, rule: &RuleDefinition) -> Result<(), DomainError> {
    let revision = i64::try_from(rule.revision).map_err(|_| DomainError::Invalid)?;
    let s = &rule.spec;
    let interval = i32::try_from(s.interval_seconds).map_err(|_| DomainError::Invalid)?;
    let for_seconds = i32::try_from(s.for_seconds).map_err(|_| DomainError::Invalid)?;
    tx.execute("INSERT INTO o11y_state_rule_revisions(rule_id,revision,name,metric_name,service_name,query,interval_seconds,for_seconds,is_enabled) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",&[&rule.id,&revision,&s.name,&s.metric_name,&s.service_name,&s.query,&interval,&for_seconds,&s.is_enabled]).await.map_err(database_error)?;
    Ok(())
}
fn next_due(now: i64, spec: &RuleSpec) -> Result<i64, DomainError> {
    now.checked_add(i64::from(spec.interval_seconds) * 1000)
        .ok_or(DomainError::Unavailable)
}
impl PostgresRuleStore {
    pub(crate) fn from_shared(connections: Connections, scope: InstallationScope) -> Self {
        Self { connections, scope }
    }
    /// Create/retry revision one. IDs belonging to another parent/scope or tombstones cannot be adopted.
    pub async fn create(
        &self,
        id: Uuid,
        sink_id: Uuid,
        spec: RuleSpec,
    ) -> Result<RuleDefinition, DomainError> {
        let rule = RuleDefinition {
            id,
            revision: 1,
            sink_id,
            spec,
        };
        rule.validate().map_err(invalid_rule)?;
        let mut client = self.connections.checkout().await?;
        let tx = begin(&mut client).await?;
        parent(&tx, sink_id, Some(&self.scope), true).await?;
        // The parent lock serializes the cap check, including independent database connections.
        if let Some(existing) = tx
            .query_opt(
                "SELECT sink_id,is_deleted FROM o11y_state_rules WHERE rule_id=$1 FOR UPDATE",
                &[&id],
            )
            .await
            .map_err(database_error)?
        {
            if existing.get::<_, Uuid>(0) != sink_id || existing.get::<_, bool>(1) {
                return Err(DomainError::NotFound);
            }
            let v = read_identity(&tx, id, &self.scope, false).await?;
            if v.rule.revision == 1 && v.rule.spec == rule.spec {
                return Ok(v.rule);
            }
            return Err(DomainError::Conflict);
        }
        let count: i64 = tx
            .query_one(
                "SELECT count(*) FROM o11y_state_rules WHERE sink_id=$1 AND NOT is_deleted",
                &[&sink_id],
            )
            .await
            .map_err(database_error)?
            .get(0);
        if count >= MAX_RULES_PER_SINK as i64 {
            return Err(DomainError::Invalid);
        }
        let next = next_due(now(&tx).await?, &rule.spec)?;
        let payload = state_bytes(&EvaluationState::default())?;
        // ON CONFLICT also handles simultaneous creates using different parent locks. Conceal
        // a collision without exposing which other parent owns the globally reserved UUID.
        let inserted=tx.execute("INSERT INTO o11y_state_rules(rule_id,sink_id,current_revision,next_evaluation_at_ms,evaluation_codec,evaluation_payload) VALUES($1,$2,1,$3,1,$4) ON CONFLICT(rule_id) DO NOTHING",&[&id,&sink_id,&next,&payload]).await.map_err(database_error)?;
        if inserted == 0 {
            return Err(DomainError::NotFound);
        }
        append(&tx, &rule).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(rule)
    }
    pub async fn get(&self, id: Uuid) -> Result<RuleDefinition, DomainError> {
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let row = read_identity(&tx, id, &self.scope, false).await?;
        if row.deleted {
            return Err(DomainError::NotFound);
        }
        Ok(row.rule)
    }
    /// Bounded nondeleted definitions, including disabled rules, in stable UUID order.
    pub async fn list_for_sink(&self, sink_id: Uuid) -> Result<Vec<RuleDefinition>, DomainError> {
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        parent(&tx, sink_id, Some(&self.scope), false).await?;
        let sql = format!(
            "SELECT {DEFINITION_COLUMNS} FROM o11y_state_rules r JOIN o11y_state_rule_revisions d ON d.rule_id=r.rule_id AND d.revision=r.current_revision WHERE r.sink_id=$1 AND NOT r.is_deleted ORDER BY r.rule_id LIMIT 101"
        );
        let rows = tx.query(&sql, &[&sink_id]).await.map_err(database_error)?;
        if rows.len() > MAX_RULES_PER_SINK {
            return Err(DomainError::Unavailable);
        }
        rows.iter().map(definition).collect()
    }
    /// CAS replacement; an exact previous-revision retry returns the committed desired spec.
    /// Every actual edit resets pending/firing state and schedules a fresh interval.
    pub async fn replace(
        &self,
        id: Uuid,
        expected_revision: u64,
        spec: RuleSpec,
    ) -> Result<RuleDefinition, DomainError> {
        spec.validate().map_err(invalid_rule)?;
        if expected_revision == 0 || expected_revision >= i64::MAX as u64 {
            return Err(DomainError::Invalid);
        }
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let old = read_identity(&tx, id, &self.scope, true).await?;
        if old.deleted {
            return Err(DomainError::NotFound);
        }
        if old.rule.spec == spec
            && (old.rule.revision == expected_revision
                || old.rule.revision == expected_revision + 1)
        {
            return Ok(old.rule);
        }
        if old.rule.revision != expected_revision {
            return Err(DomainError::Conflict);
        }
        let rule = RuleDefinition {
            revision: expected_revision + 1,
            spec,
            ..old.rule
        };
        rule.validate().map_err(invalid_rule)?;
        append(&tx, &rule).await?;
        let next = next_due(now(&tx).await?, &rule.spec)?;
        let payload = state_bytes(&EvaluationState::default())?;
        let revision = rule.revision as i64;
        tx.execute("UPDATE o11y_state_rules SET current_revision=$2,next_evaluation_at_ms=$3,evaluation_codec=1,evaluation_payload=$4,lease_token=NULL,lease_until_ms=NULL,evaluation_time_ms=NULL,missed_slots=NULL WHERE rule_id=$1",&[&id,&revision,&next,&payload]).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(rule)
    }
    pub async fn delete(&self, id: Uuid, expected_revision: u64) -> Result<(), DomainError> {
        if expected_revision == 0 || expected_revision > i64::MAX as u64 {
            return Err(DomainError::Invalid);
        }
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let row = read_identity(&tx, id, &self.scope, true).await?;
        if row.rule.revision != expected_revision {
            return Err(DomainError::Conflict);
        }
        tx.execute("UPDATE o11y_state_rules SET is_deleted=true,lease_token=NULL,lease_until_ms=NULL,evaluation_time_ms=NULL,missed_slots=NULL WHERE rule_id=$1",&[&id]).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }
    pub async fn status(&self, id: Uuid) -> Result<RuleStatus, DomainError> {
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let row = read_rule(&tx, id, Some(&self.scope), false).await?;
        if row.deleted {
            return Err(DomainError::NotFound);
        }
        Ok(row.status(now(&tx).await?))
    }
}
impl PostgresRuleDirectory {
    pub(crate) fn from_shared(connections: Connections) -> Self {
        Self { connections }
    }
    /// Claim one latest due slot with a fixed sixty-second lease. Busy installation skips
    /// are process-local admission hints, never authorization or a durable pause mechanism.
    /// Corrupt definitions/parents receive only a sixty-second backoff and return Unavailable;
    /// persisted evaluation corruption fails closed at finalize. No evaluation state is reset
    /// or synthesized. Operator repair is required; other due rows remain claimable.
    pub async fn claim_due(
        &self,
        skip_installations: &[ClientId],
    ) -> Result<Option<RuleClaim>, DomainError> {
        if skip_installations.len() > MAX_BUSY_INSTALLATIONS {
            return Err(DomainError::Invalid);
        }
        let skips = skip_installations
            .iter()
            .map(|v| v.as_str().to_owned())
            .collect::<Vec<_>>();
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let clock = now(&tx).await?;
        let row=tx.query_opt("SELECT r.rule_id,r.next_evaluation_at_ms FROM o11y_state_rules r JOIN o11y_state_sinks s USING(sink_id) JOIN o11y_state_rule_revisions d ON d.rule_id=r.rule_id AND d.revision=r.current_revision WHERE NOT r.is_deleted AND d.is_enabled AND r.next_evaluation_at_ms<=$1 AND (r.lease_token IS NULL OR r.lease_until_ms<=$1) AND NOT(s.installation_id=ANY($2::text[])) ORDER BY r.next_evaluation_at_ms,r.rule_id FOR UPDATE OF r SKIP LOCKED LIMIT 1",&[&clock,&skips]).await.map_err(database_error)?;
        let Some(row) = row else { return Ok(None) };
        let id: Uuid = row.get(0);
        let due: i64 = row.get(1);
        let token = Uuid::new_v4();
        let until = clock
            .checked_add(LEASE_MS)
            .ok_or(DomainError::Unavailable)?;
        // Reserve a short backoff before decoding operator-managed records. A corrupt
        // definition/parent cannot monopolize the due queue. Do not read evaluation bytes
        // here: finalization alone needs them and fails closed if persisted state is corrupt.
        tx.execute("UPDATE o11y_state_rules SET lease_token=$2,lease_until_ms=$3,evaluation_time_ms=$4,missed_slots=0 WHERE rule_id=$1",&[&id,&token,&until,&due]).await.map_err(database_error)?;
        let admission: Result<_,DomainError>=async {
            let sql=format!("SELECT {DEFINITION_COLUMNS} FROM o11y_state_rules r JOIN o11y_state_rule_revisions d ON d.rule_id=r.rule_id AND d.revision=r.current_revision WHERE r.rule_id=$1");
            let rule=definition(&tx.query_one(&sql,&[&id]).await.map_err(database_error)?)?;
            let sink=parent(&tx,rule.sink_id,None,false).await?;
            let interval=i64::from(rule.spec.interval_seconds)*1000;
            let missed=(clock-due)/interval;
            let scheduled=due+missed*interval;
            Ok((rule,sink,missed,scheduled))
        }.await;
        let (rule, sink, missed, scheduled) = match admission {
            Ok(value) => value,
            Err(_) => {
                tx.commit().await.map_err(database_error)?;
                return Err(DomainError::Unavailable);
            }
        };
        tx.execute("UPDATE o11y_state_rules SET lease_token=$2,lease_until_ms=$3,evaluation_time_ms=$4,missed_slots=$5 WHERE rule_id=$1",&[&id,&token,&until,&scheduled,&missed]).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(Some(RuleClaim {
            rule,
            sink,
            lease_token: token,
            evaluation_time_ms: scheduled,
            missed_slots: missed as u64,
        }))
    }
    /// Atomically finalize one unexpired current lease. No SDK/query work occurs inside
    /// this transaction, and stale, expired or replayed claims never replace stored state.
    pub async fn finalize(
        &self,
        claim: &RuleClaim,
        outcome: EvaluationOutcome,
    ) -> Result<RuleStatus, DomainError> {
        claim.rule.validate().map_err(invalid_rule)?;
        let mut c = self.connections.checkout().await?;
        let tx = begin(&mut c).await?;
        let row = read_rule(&tx, claim.rule.id, None, true)
            .await
            .map_err(|e| {
                if e == DomainError::NotFound {
                    DomainError::Conflict
                } else {
                    e
                }
            })?;
        let clock = now(&tx).await?;
        if row.deleted
            || !row.rule.spec.is_enabled
            || row.rule != claim.rule
            || row.token != Some(claim.lease_token)
            || row.until.is_none_or(|until| until <= clock)
            || row.scheduled != Some(claim.evaluation_time_ms)
            || row.missed != i64::try_from(claim.missed_slots).ok()
            || claim.sink.sink.snapshot.reference.id.0 != row.rule.sink_id
            || claim.sink.sink.snapshot.installation != row.owner
        {
            return Err(DomainError::Conflict);
        }
        let outcome = match outcome {
            EvaluationOutcome::Success(success)
                if success.source.sink_revision
                    != claim.sink.sink.snapshot.reference.revision.0.0
                    || !claim.sink.sink.snapshot.destinations.iter().any(|target| {
                        target.signal == Signal::Metrics
                            && target.table_id.0 == success.source.table_id
                    }) =>
            {
                EvaluationOutcome::Failure(EvaluationFailure::Corrupt)
            }
            other => other,
        };
        let input = EvaluationInput {
            evaluation_time_ms: claim.evaluation_time_ms,
            completed_at_ms: clock,
            missed_slots: claim.missed_slots,
            outcome,
        };
        // Invalid/oversized supplied successes are failed evaluations, never partial success or
        // an endlessly retried expired lease. Decoding already validated the persisted state.
        let evaluation = match apply_evaluation(&row.rule, &row.evaluation, input.clone()) {
            Ok(state) => state,
            Err(RuleError::StaleEvaluation) => return Err(DomainError::Conflict),
            Err(error) => {
                let failure = match error {
                    RuleError::BudgetExceeded => EvaluationFailure::BudgetExceeded,
                    _ => EvaluationFailure::Corrupt,
                };
                apply_evaluation(
                    &row.rule,
                    &row.evaluation,
                    EvaluationInput {
                        outcome: EvaluationOutcome::Failure(failure),
                        ..input
                    },
                )
                .map_err(|_| DomainError::Unavailable)?
            }
        };
        let payload = state_bytes(&evaluation)?;
        let next = next_due(claim.evaluation_time_ms, &row.rule.spec)?;
        tx.execute("UPDATE o11y_state_rules SET evaluation_codec=1,evaluation_payload=$2,next_evaluation_at_ms=$3,lease_token=NULL,lease_until_ms=NULL,evaluation_time_ms=NULL,missed_slots=NULL WHERE rule_id=$1",&[&row.rule.id,&payload,&next]).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(RuleStatus {
            rule_revision: row.rule.revision,
            next_evaluation_at_ms: next,
            is_evaluating: false,
            evaluation,
        })
    }
}
