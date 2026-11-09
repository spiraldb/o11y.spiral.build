//! Live installation admission through public generated Spiral clients.

use futures::future::BoxFuture;
use o11y_model::{ClientId, SinkSnapshot};
use spiral::api::apps::objects::InstallationStatus;
use spiral::{CallError, Client, Error};

use crate::{AdmissionError, InstallationAdmission, InstallationPermit, now};

/// A live gate for installations owned by the configured Application.
///
/// The host supplies a Client with renewable Application credentials and configured
/// platform endpoints. Every call checks live installation metadata, including while
/// the installation cannot obtain its own credentials. Intake and buffered replay
/// check this gate without caching the result.
/// The installation-authenticated SDK write separately enforces current Table and
/// Project grants before mutation.
#[derive(Clone)]
pub struct SpiralInstallationAdmission {
    client: Client,
    application_id: ClientId,
}
impl SpiralInstallationAdmission {
    pub fn new(client: Client, application_id: ClientId) -> Self {
        Self {
            client,
            application_id,
        }
    }

    async fn check(&self, snapshot: &SinkSnapshot) -> Result<InstallationPermit, AdmissionError> {
        snapshot.validate().map_err(|_| AdmissionError::NotFound)?;
        let installation = self
            .client
            .applications()
            .current()
            .installation(snapshot.installation.installation_id.as_str())
            .get()
            .await
            .map_err(sdk_error)?
            .installation;
        if installation.id != snapshot.installation.installation_id.as_str()
            || installation.organization_id != snapshot.installation.organization_id.as_str()
            || installation.application_id != self.application_id.as_str()
            || installation.status != InstallationStatus::Active
        {
            return Err(AdmissionError::NotFound);
        }
        // This five-second receipt bounds immediate intake use. It records when live
        // installation admission succeeded; it does not establish destination grants.
        // Publication independently enforces current platform authorization.
        let expires_at_unix_nanos = now()?
            .checked_add(5_000_000_000)
            .ok_or(AdmissionError::Unavailable)?;
        Ok(InstallationPermit {
            scope: snapshot.installation.clone(),
            approved: installation.approved,
            expires_at_unix_nanos,
        })
    }
}
impl InstallationAdmission for SpiralInstallationAdmission {
    fn current<'a>(
        &'a self,
        snapshot: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>> {
        Box::pin(self.check(snapshot))
    }
}

fn call_error<E>(error: CallError<E>) -> AdmissionError {
    let status = match error {
        CallError::Service(failure) => Some(failure.status()),
        CallError::UnknownRemote(failure) => Some(failure.status()),
        _ => None,
    };
    match status {
        Some(401 | 403 | 404) => AdmissionError::NotFound,
        _ => AdmissionError::Unavailable,
    }
}
fn sdk_error(error: Error) -> AdmissionError {
    match error {
        Error::Applications(error) => call_error(*error),
        _ => AdmissionError::Unavailable,
    }
}
