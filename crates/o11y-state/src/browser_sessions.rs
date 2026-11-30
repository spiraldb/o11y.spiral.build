//! App-bound storage for delegated browser refresh grants. The host owns OAuth, cookie
//! handling, and verification of current user and installation authority.

use std::sync::Arc;
use std::time::Duration;

use o11y_model::{ClientId, DomainError, OrgId, UserId};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use secrecy::{ExposeSecret, SecretString, zeroize::Zeroizing};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::session::{Connections, durable_transaction};
use crate::{PostgresSinkDatabase, database_error};

const MAX_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_GRANT_BYTES: usize = 65_536;
const SEAL_VERSION: u8 = 1;

/// Opaque browser credential. Cookie encoding and parsing belong to the HTTP layer.
pub struct BrowserSessionHandle([u8; 32]);

impl BrowserSessionHandle {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }
}

/// Exclusive refresh attempt for one browser session. A dropped or abandoned claim cannot be
/// reclaimed, since the issuer may already have rotated its credential.
pub struct RefreshClaim {
    digest: [u8; 32],
    id: Uuid,
    user_id: UserId,
    organization_id: OrgId,
    grant: SecretString,
}

impl RefreshClaim {
    pub fn user_id(&self) -> &UserId {
        &self.user_id
    }

    pub fn organization_id(&self) -> &OrgId {
        &self.organization_id
    }

    pub fn grant(&self) -> &SecretString {
        &self.grant
    }
}

/// Session state for a single configured Application. The sealing key stays outside PostgreSQL.
#[derive(Clone)]
pub struct BrowserSessionStore {
    connections: Connections,
    context_digest: [u8; 32],
    key: Arc<LessSafeKey>,
}

impl PostgresSinkDatabase {
    /// The issuer and resource must be the exact values the host verifies and uses for OAuth.
    pub fn browser_sessions(
        &self,
        application_id: ClientId,
        issuer: &str,
        resource: &str,
        sealing_key: &[u8; 32],
    ) -> Result<BrowserSessionStore, DomainError> {
        valid_id(application_id.as_str())?;
        if issuer.is_empty() || resource.is_empty() || issuer.len() > 2048 || resource.len() > 2048
        {
            return Err(DomainError::Invalid);
        }
        let context = serde_json::to_vec(&(application_id.as_str(), issuer, resource))
            .map_err(|_| DomainError::Invalid)?;
        let key = UnboundKey::new(&AES_256_GCM, sealing_key).map_err(|_| DomainError::Invalid)?;
        Ok(BrowserSessionStore {
            connections: self.connections.clone(),
            context_digest: Sha256::digest(context).into(),
            key: Arc::new(LessSafeKey::new(key)),
        })
    }
}

impl BrowserSessionStore {
    /// Create a new session from a host-verified delegated grant. The absolute deadline is
    /// bounded by both the caller's requested lifetime and the store's 30-day maximum.
    pub async fn create(
        &self,
        user_id: &UserId,
        organization_id: &OrgId,
        grant: &SecretString,
        lifetime: Duration,
    ) -> Result<BrowserSessionHandle, DomainError> {
        valid_id(user_id.as_str())?;
        valid_id(organization_id.as_str())?;
        if lifetime.as_secs() == 0 || lifetime > MAX_LIFETIME {
            return Err(DomainError::Invalid);
        }
        let lifetime = lifetime.as_secs() as i32;
        let handle = BrowserSessionHandle(random()?);
        let digest = handle.digest();
        let sealed = self.seal(&digest, user_id, organization_id, grant)?;
        let mut client = self.connections.checkout().await?;
        let tx = durable_transaction(&mut client).await?;
        tx.execute(
            "INSERT INTO o11y_state_browser_sessions
             (context_digest, handle_digest, user_id, organization_id, expires_at, sealed_grant)
             VALUES ($1, $2, $3, $4, clock_timestamp() + $5::int * interval '1 second', $6)",
            &[
                &self.context_digest.as_slice(),
                &digest.as_slice(),
                &user_id.as_str(),
                &organization_id.as_str(),
                &lifetime,
                &sealed,
            ],
        )
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(handle)
    }

    /// Hand out the old grant only after its durable removal from PostgreSQL. Other callers
    /// get `Conflict` while the attempt is in progress. An expired attempt requires fresh login.
    pub async fn claim_refresh(
        &self,
        handle: &BrowserSessionHandle,
    ) -> Result<RefreshClaim, DomainError> {
        let digest = handle.digest();
        let id = Uuid::new_v4();
        let mut client = self.connections.checkout().await?;
        let tx = durable_transaction(&mut client).await?;
        let row = tx
            .query_opt(
                "SELECT user_id, organization_id, sealed_grant FROM o11y_state_browser_sessions
             WHERE context_digest = $1 AND handle_digest = $2
               AND LEAST(expires_at, claim_until) > clock_timestamp() FOR UPDATE",
                &[&self.context_digest.as_slice(), &digest.as_slice()],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        let user_id = UserId::from(row.get::<_, String>(0));
        let organization_id = OrgId::from(row.get::<_, String>(1));
        let sealed: Option<Vec<u8>> = row.get(2);
        let sealed = sealed.ok_or(DomainError::Conflict)?;
        let grant = self.open(&digest, &user_id, &organization_id, sealed)?;
        let count = tx.execute(
            "UPDATE o11y_state_browser_sessions
             SET sealed_grant = NULL, claim_id = $3, claim_until = clock_timestamp() + interval '30 seconds'
             WHERE context_digest = $1 AND handle_digest = $2 AND expires_at > clock_timestamp()",
            &[&self.context_digest.as_slice(), &digest.as_slice(), &id],
        ).await.map_err(database_error)?;
        if count == 0 {
            return Err(DomainError::NotFound);
        }
        tx.commit().await.map_err(database_error)?;
        Ok(RefreshClaim {
            digest,
            id,
            user_id,
            organization_id,
            grant,
        })
    }

    /// Save the replacement grant after the host verifies the same user and Organization.
    /// On failure, the host must discard the response and attempt issuer revocation of any
    /// newly returned grant. Do not retry the old grant or expose the response to the browser.
    pub async fn finish_refresh(
        &self,
        claim: &RefreshClaim,
        grant: &SecretString,
    ) -> Result<(), DomainError> {
        let sealed = self.seal(&claim.digest, &claim.user_id, &claim.organization_id, grant)?;
        let mut client = self.connections.checkout().await?;
        let tx = durable_transaction(&mut client).await?;
        // Lock before checking time so waiting on a row cannot extend the claim deadline.
        tx.query_opt(
            "SELECT 1 FROM o11y_state_browser_sessions
             WHERE context_digest = $1 AND handle_digest = $2 AND claim_id = $3 FOR UPDATE",
            &[
                &self.context_digest.as_slice(),
                &claim.digest.as_slice(),
                &claim.id,
            ],
        )
        .await
        .map_err(database_error)?
        .ok_or(DomainError::NotFound)?;
        let count = tx
            .execute(
                "UPDATE o11y_state_browser_sessions
             SET sealed_grant = $4, claim_id = NULL, claim_until = NULL
             WHERE context_digest = $1 AND handle_digest = $2 AND claim_id = $3
               AND LEAST(expires_at, claim_until) > clock_timestamp()",
                &[
                    &self.context_digest.as_slice(),
                    &claim.digest.as_slice(),
                    &claim.id,
                    &sealed,
                ],
            )
            .await
            .map_err(database_error)?;
        if count == 0 {
            return Err(DomainError::NotFound);
        }
        tx.commit().await.map_err(database_error)
    }

    /// Invalidate only this failed attempt. A stale attempt cannot delete a newer grant.
    pub async fn invalidate_refresh(&self, claim: &RefreshClaim) -> Result<(), DomainError> {
        let mut client = self.connections.checkout().await?;
        let tx = durable_transaction(&mut client).await?;
        tx.execute(
            "DELETE FROM o11y_state_browser_sessions
             WHERE context_digest = $1 AND handle_digest = $2 AND claim_id = $3",
            &[
                &self.context_digest.as_slice(),
                &claim.digest.as_slice(),
                &claim.id,
            ],
        )
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }

    /// Delete the session and return an idle grant for the host to revoke. A refresh in flight
    /// may have the only copy. Its completion cannot recreate the deleted session.
    pub async fn logout(
        &self,
        handle: &BrowserSessionHandle,
    ) -> Result<Option<SecretString>, DomainError> {
        let digest = handle.digest();
        let mut client = self.connections.checkout().await?;
        let tx = durable_transaction(&mut client).await?;
        let row = tx.query_opt(
            "DELETE FROM o11y_state_browser_sessions WHERE context_digest = $1 AND handle_digest = $2
             RETURNING user_id, organization_id, sealed_grant",
            &[&self.context_digest.as_slice(), &digest.as_slice()],
        ).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        let Some(row) = row else { return Ok(None) };
        let sealed: Option<Vec<u8>> = row.get(2);
        sealed
            .map(|sealed| {
                self.open(
                    &digest,
                    &UserId::from(row.get::<_, String>(0)),
                    &OrgId::from(row.get::<_, String>(1)),
                    sealed,
                )
            })
            .transpose()
    }

    /// Reclaim expired sessions or abandoned refresh attempts in bounded batches.
    pub async fn purge_expired(&self, limit: u32) -> Result<u64, DomainError> {
        if !(1..=1000).contains(&limit) {
            return Err(DomainError::Invalid);
        }
        let limit = i64::from(limit);
        self.connections.checkout().await?.execute(
            "WITH expired AS (
                 SELECT handle_digest FROM o11y_state_browser_sessions
                 WHERE context_digest = $1 AND LEAST(expires_at, claim_until) <= statement_timestamp()
                 ORDER BY LEAST(expires_at, claim_until), handle_digest LIMIT $2 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM o11y_state_browser_sessions s USING expired e
             WHERE s.context_digest = $1 AND s.handle_digest = e.handle_digest",
            &[&self.context_digest.as_slice(), &limit],
        ).await.map_err(database_error)
    }

    fn aad(
        &self,
        digest: &[u8; 32],
        user_id: &UserId,
        organization_id: &OrgId,
    ) -> Result<Vec<u8>, DomainError> {
        serde_json::to_vec(&(
            "o11y-browser-session",
            SEAL_VERSION,
            self.context_digest.as_slice(),
            digest,
            user_id.as_str(),
            organization_id.as_str(),
        ))
        .map_err(|_| DomainError::Invalid)
    }

    fn seal(
        &self,
        digest: &[u8; 32],
        user_id: &UserId,
        organization_id: &OrgId,
        grant: &SecretString,
    ) -> Result<Vec<u8>, DomainError> {
        let bytes = grant.expose_secret().as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_GRANT_BYTES {
            return Err(DomainError::Invalid);
        }
        let nonce = random::<NONCE_LEN>()?;
        let aad = self.aad(digest, user_id, organization_id)?;
        let mut sealed = Vec::with_capacity(1 + NONCE_LEN + bytes.len() + AES_256_GCM.tag_len());
        sealed.push(SEAL_VERSION);
        sealed.extend(nonce);
        let mut plaintext = Zeroizing::new(bytes.to_vec());
        let tag = self
            .key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut plaintext,
            )
            .map_err(|_| DomainError::Unavailable)?;
        sealed.extend(plaintext.iter());
        sealed.extend(tag.as_ref());
        Ok(sealed)
    }

    fn open(
        &self,
        digest: &[u8; 32],
        user_id: &UserId,
        organization_id: &OrgId,
        sealed: Vec<u8>,
    ) -> Result<SecretString, DomainError> {
        let mut sealed = Zeroizing::new(sealed);
        let (version, rest) = sealed.split_first_mut().ok_or(DomainError::Invalid)?;
        if *version != SEAL_VERSION {
            return Err(DomainError::Invalid);
        }
        let (nonce, body) = rest
            .split_at_mut_checked(NONCE_LEN)
            .ok_or(DomainError::Invalid)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| DomainError::Invalid)?;
        let aad = self.aad(digest, user_id, organization_id)?;
        let plaintext = self
            .key
            .open_in_place(nonce, Aad::from(aad), body)
            .map_err(|_| DomainError::Invalid)?;
        let text = std::str::from_utf8(plaintext).map_err(|_| DomainError::Invalid)?;
        Ok(SecretString::from(text))
    }
}

fn valid_id(id: &str) -> Result<(), DomainError> {
    if !(1..=256).contains(&id.len()) || id.contains('\0') {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

fn random<const N: usize>() -> Result<[u8; N], DomainError> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| DomainError::Unavailable)?;
    Ok(bytes)
}
