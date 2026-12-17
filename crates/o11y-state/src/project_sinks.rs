//! Display names of Project sinks. The sink itself lives in Spiral; the app keeps only its name
//! for the installation. Persistence is not authorization: the host checks that the delegated
//! user can see the sink before reading a name, and can write it before renaming it.
use o11y_model::{DomainError, SinkTag};

use crate::{PostgresSinkStore, database_error};

/// The longest display name, in UTF-8 bytes, as for app sinks.
const MAX_NAME_BYTES: usize = 256;

/// A Project sink, by its Project and tag, and its display name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectSinkName {
    pub project_id: String,
    pub tag: SinkTag,
    pub name: String,
}

/// `name` as a sink's display name: trimmed, nonempty, at most 256 bytes and without control
/// characters.
pub fn project_sink_name(name: &str) -> Result<String, DomainError> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(DomainError::Invalid);
    }
    Ok(name.to_owned())
}

fn validate(sink: &ProjectSinkName) -> Result<(), DomainError> {
    if sink.project_id.is_empty() || sink.project_id.len() > MAX_NAME_BYTES {
        return Err(DomainError::Invalid);
    }
    if project_sink_name(&sink.name)? != sink.name {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

impl PostgresSinkStore {
    /// The display names of `sinks` in this installation, in the same order. A sink without a
    /// name is recorded with the one given for it; a sink that has one keeps it.
    pub async fn name_project_sinks(
        &self,
        sinks: &[ProjectSinkName],
        created_at_ms: i64,
    ) -> Result<Vec<ProjectSinkName>, DomainError> {
        if sinks.is_empty() {
            return Ok(Vec::new());
        }
        if created_at_ms < 0 {
            return Err(DomainError::Invalid);
        }
        for sink in sinks {
            validate(sink)?;
        }
        let projects: Vec<&str> = sinks.iter().map(|sink| sink.project_id.as_str()).collect();
        let tags: Vec<&str> = sinks.iter().map(|sink| sink.tag.as_str()).collect();
        let names: Vec<&str> = sinks.iter().map(|sink| sink.name.as_str()).collect();
        let client = self.connections.checkout().await?;
        client
            .execute(
                "INSERT INTO o11y_state_project_sinks
                     (organization_id, installation_id, project_id, tag, name, created_at_ms)
                 SELECT $1, $2, project_id, tag, name, $6
                 FROM unnest($3::text[], $4::text[], $5::text[]) AS s(project_id, tag, name)
                 ON CONFLICT DO NOTHING",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &projects,
                    &tags,
                    &names,
                    &created_at_ms,
                ],
            )
            .await
            .map_err(database_error)?;
        let rows = client
            .query(
                "SELECT n.project_id, n.tag, n.name
                 FROM o11y_state_project_sinks n
                 JOIN unnest($3::text[], $4::text[]) AS s(project_id, tag)
                 USING (project_id, tag)
                 WHERE n.organization_id=$1 AND n.installation_id=$2",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &projects,
                    &tags,
                ],
            )
            .await
            .map_err(database_error)?;
        sinks
            .iter()
            .map(|sink| {
                rows.iter()
                    .find(|row| {
                        row.get::<_, &str>(0) == sink.project_id
                            && row.get::<_, &str>(1) == sink.tag.as_str()
                    })
                    .map(|row| ProjectSinkName {
                        project_id: sink.project_id.clone(),
                        tag: sink.tag.clone(),
                        name: row.get(2),
                    })
                    .ok_or(DomainError::Unavailable)
            })
            .collect()
    }

    /// Give the sink the display name `sink.name`, whether or not it had one.
    pub async fn rename_project_sink(
        &self,
        sink: &ProjectSinkName,
        created_at_ms: i64,
    ) -> Result<(), DomainError> {
        validate(sink)?;
        if created_at_ms < 0 {
            return Err(DomainError::Invalid);
        }
        let client = self.connections.checkout().await?;
        client
            .execute(
                "INSERT INTO o11y_state_project_sinks
                     (organization_id, installation_id, project_id, tag, name, created_at_ms)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (organization_id, installation_id, project_id, tag)
                 DO UPDATE SET name=EXCLUDED.name",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &sink.project_id,
                    &sink.tag.as_str(),
                    &sink.name,
                    &created_at_ms,
                ],
            )
            .await
            .map_err(database_error)?;
        Ok(())
    }
}
