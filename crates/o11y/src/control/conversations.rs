//! Group each enabled signal at its own delegated, immutable snapshot.
use o11y_api::objects::{ConversationCount, ConversationGroups};
use o11y_storage::{ConversationSignal, count_conversations};

use super::*;

pub(super) async fn list(
    plane: &ControlPlane,
    auth: AuthHeader,
    id: SinkId,
    request: ConversationWindow,
) -> ControlResult<ListConversationsResponse> {
    let (start, end) = (request.start_time_unix_nano.0, request.end_time_unix_nano.0);
    if start >= end || end - start > 86_400_000_000_000 {
        return Err(invalid());
    }
    timeout_at((Instant::now() + Duration::from_secs(20)).into(), async {
        let mut context = plane.context(&auth).await?;
        let (named, tables) = plane.load(&context, id.clone()).await?;
        context.admit_sink(&id)?;
        let table_for = |signal| -> ControlResult<&Table> {
            let (_, destination) = configuration(&named, signal)?;
            tables
                .iter()
                .find(|t| t.identity().resource_id == destination.table_id.0)
                .ok_or_else(not_found)
        };
        let counts = async |table: &Table, signal| -> ControlResult<ConversationGroups> {
            let counts = count_conversations(table, &id, signal, start, end)
                .await
                .map_err(domain_error)?;
            Ok(ConversationGroups {
                version_id: table.identity().version_id,
                truncated: counts.truncated,
                groups: counts
                    .groups
                    .into_iter()
                    .map(|g| ConversationCount {
                        conversation_id: g.id,
                        rows: g.rows.into(),
                        last_seen_unix_nano: g.last_seen.into(),
                    })
                    .collect(),
            })
        };
        let (logs, spans) = tokio::try_join!(
            counts(table_for(Signal::Logs)?, ConversationSignal::Logs),
            async {
                if named.traces_binding.is_some() {
                    Ok(Some(
                        counts(table_for(Signal::Traces)?, ConversationSignal::Spans).await?,
                    ))
                } else {
                    Ok(None)
                }
            }
        )?;
        Ok(ListConversationsResponse { logs, spans })
    })
    .await
    .map_err(|_| domain_error(DomainError::DeadlineExceeded))?
}
