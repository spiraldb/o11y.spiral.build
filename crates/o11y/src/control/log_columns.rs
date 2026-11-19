//! Delegated, add-only native log columns. Immutable app revisions own the mapping.
use std::slice::from_ref;
use std::sync::Arc;
use std::time::Duration;

use o11y_api::objects::{
    ConfigureLogResourceColumnRequest, LogResourceColumn, LogResourceColumnsResponse, SinkId,
};
use o11y_auth::DelegatedContext;
use o11y_model::{
    ResourceStringPromotion, Signal, TableId, VersionId, logs_processor_revision,
    validate_resource_string_promotions,
};
use o11y_state::NamedSink;
use o11y_storage::{
    ensure_http_log_columns, resource_string_column, validate_log_resource_columns,
};
use spiral::arrow_schema::DataType;
use spiral::{SchemaChange, Table};
use spiral_contract::auth::AuthHeader;
use tokio::time::timeout;

use super::{
    ControlPlane, ControlResult, O11yError, auth_error, configuration, http_columns_error, invalid,
    not_found, publication_error, sdk_error, state_error, unavailable,
};

const DEADLINE: Duration = Duration::from_secs(20);

fn response(named: &NamedSink, table: &Table) -> LogResourceColumnsResponse {
    LogResourceColumnsResponse {
        sink_revision: named.sink.snapshot.reference.revision.clone(),
        table_id: table.identity().resource_id,
        version_id: table.identity().version_id,
        columns: named
            .log_resource_columns
            .iter()
            .map(|column| LogResourceColumn {
                column_name: column.column_name.clone(),
                attribute_key: column.attribute_key.clone(),
            })
            .collect(),
    }
}

impl ControlPlane {
    pub(super) async fn reconcile_http_columns(
        &self,
        context: &DelegatedContext,
        named: &NamedSink,
    ) -> ControlResult<Table> {
        let (binding, destination) = configuration(named, Signal::Logs)?;
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let head = project.branch(&binding.branch).await.map_err(sdk_error)?;
        let table = head.table(&binding.path).await.map_err(sdk_error)?;
        if table.identity().resource_id != destination.table_id.0 {
            return Err(not_found());
        }
        let permit = context
            .authorize_configuration_write(
                TableId(destination.table_id.0),
                VersionId(table.identity().version_id),
            )
            .await
            .map_err(auth_error)?;
        if permit.project_id().as_str() != binding.project_id {
            return Err(not_found());
        }
        let next = ensure_http_log_columns(&table)
            .await
            .map_err(http_columns_error)?;
        if next.identity().version_id != table.identity().version_id {
            let mut commit = head.commit();
            commit.update_table(&next).map_err(|_| unavailable())?;
            commit.publish().await.map_err(publication_error)?;
        }
        Ok(next)
    }
    pub(super) async fn list_log_resource_columns_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> ControlResult<LogResourceColumnsResponse> {
        timeout(DEADLINE, async {
            let context = self.context(&auth).await?;
            let (named, tables) = self.load(&context, id).await?;
            let (_, destination) = configuration(&named, Signal::Logs)?;
            let table = tables
                .into_iter()
                .find(|table| table.identity().resource_id == destination.table_id.0)
                .ok_or_else(not_found)?;
            let schema = table
                .schema_definition()
                .await
                .map_err(sdk_error)?
                .input_schema()
                .map_err(sdk_error)?;
            validate_log_resource_columns(&schema, &named.log_resource_columns)
                .map_err(|_| unavailable())?;
            Ok(response(&named, &table))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn configure_log_resource_column_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        column_name: String,
        request: ConfigureLogResourceColumnRequest,
    ) -> ControlResult<LogResourceColumnsResponse> {
        timeout(DEADLINE, async {
            let promotion = ResourceStringPromotion {
                column_name,
                attribute_key: request.attribute_key,
            };
            validate_resource_string_promotions(from_ref(&promotion)).map_err(|_| invalid())?;
            let context = self.context(&auth).await?;
            let (mut named, _) = self.load(&context, id).await?;
            let (binding, destination) = configuration(&named, Signal::Logs)?;
            let binding = binding.clone();
            let expected_table = destination.table_id.0;
            // Keep the exact head used for the schema mutation and Catalog publication.
            let project = context
                .client()
                .map_err(auth_error)?
                .project(&binding.project_id)
                .map_err(|_| unavailable())?;
            let head = project.branch(&binding.branch).await.map_err(sdk_error)?;
            let table = head.table(&binding.path).await.map_err(sdk_error)?;
            if table.identity().resource_id != expected_table {
                return Err(not_found());
            }
            let permit = context
                .authorize_configuration_write(
                    TableId(expected_table),
                    VersionId(table.identity().version_id),
                )
                .await
                .map_err(auth_error)?;
            if permit.project_id().as_str() != binding.project_id {
                return Err(not_found());
            }
            // Even matching retries require current write authority before exposing state.
            let description = table.schema_definition().await.map_err(sdk_error)?;
            let schema = description.input_schema().map_err(sdk_error)?;
            validate_log_resource_columns(&schema, &named.log_resource_columns)
                .map_err(|_| unavailable())?;
            if let Some(existing) = named
                .log_resource_columns
                .iter()
                .find(|column| column.column_name == promotion.column_name)
            {
                return if *existing == promotion {
                    Ok(response(&named, &table))
                } else {
                    Err(O11yError::Conflict {})
                };
            }
            if named.sink.snapshot.reference.revision != request.expected_revision
                || named
                    .log_resource_columns
                    .iter()
                    .any(|column| column.attribute_key == promotion.attribute_key)
            {
                return Err(O11yError::Conflict {});
            }
            let mut columns = named.log_resource_columns.clone();
            columns.push(promotion.clone());
            columns.sort_by(|left, right| left.column_name.cmp(&right.column_name));
            validate_resource_string_promotions(&columns).map_err(|_| invalid())?;
            let table = if let Ok(field) = schema.field_with_name(&promotion.column_name) {
                // Explicitly adopt compatible columns for future writes. Historical values
                // are not asserted to have been produced by this newly retained definition.
                if field.data_type() != &DataType::Utf8
                    || !field.is_nullable()
                    || field.metadata().contains_key("ARROW:extension:name")
                {
                    return Err(O11yError::Conflict {});
                }
                validate_log_resource_columns(&schema, &columns).map_err(|_| unavailable())?;
                table
            } else {
                if description
                    .schema()
                    .map_err(sdk_error)?
                    .field_with_name(&promotion.column_name)
                    .is_ok()
                {
                    return Err(O11yError::Conflict {});
                }
                let field = resource_string_column(&promotion).map_err(|_| invalid())?;
                let next = table
                    .alter_schema([SchemaChange::AddColumn {
                        field: Arc::new(field),
                        after: None,
                    }])
                    .await
                    .map_err(sdk_error)?;
                let schema = next
                    .schema_definition()
                    .await
                    .map_err(sdk_error)?
                    .input_schema()
                    .map_err(sdk_error)?;
                validate_log_resource_columns(&schema, &columns).map_err(|_| unavailable())?;
                let mut commit = head.commit();
                commit.update_table(&next).map_err(|_| unavailable())?;
                commit.publish().await.map_err(publication_error)?;
                next
            };
            // A failed/CAS-conflicted state write may leave a nullable unconfigured column.
            // Old revisions keep writing null there; retry can adopt it without changing data.
            let processor = logs_processor_revision(&columns).map_err(|_| invalid())?;
            named.log_resource_columns = columns;
            named
                .sink
                .snapshot
                .destinations
                .iter_mut()
                .find(|destination| destination.signal == Signal::Logs)
                .ok_or_else(unavailable)?
                .processing
                .processor = processor;
            let store = self
                .database
                .installation(context.require_installation().map_err(auth_error)?.clone());
            let named = store.replace(named).await.map_err(state_error)?;
            Ok(response(&named, &table))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }
}
