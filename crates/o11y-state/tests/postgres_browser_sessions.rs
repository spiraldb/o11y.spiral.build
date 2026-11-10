//! Browser session state against the committed PostgreSQL migrations.

use std::time::Duration;

use o11y_model::{ClientId, DomainError, OrgId, UserId};
use o11y_state::{BrowserSessionHandle, BrowserSessionStore, PostgresSinkDatabase};
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};

#[path = "support/database.rs"]
mod database;
use database::Database;

const SEALING_KEY: [u8; 32] = [17; 32];
const LIFETIME: Duration = Duration::from_secs(600);

async fn sessions(db: &Database, application: &str) -> BrowserSessionStore {
    sessions_for_issuer(db, application, "https://auth.test").await
}

async fn sessions_for_issuer(
    db: &Database,
    application: &str,
    issuer: &str,
) -> BrowserSessionStore {
    PostgresSinkDatabase::open(db.client().await)
        .await
        .unwrap()
        .browser_sessions(
            ClientId::from(application),
            issuer,
            "https://api.test",
            &SEALING_KEY,
        )
        .unwrap()
}

async fn create(store: &BrowserSessionStore) -> BrowserSessionHandle {
    store
        .create(
            &UserId::from("user_alex"),
            &OrgId::from("org_spiral"),
            &SecretString::from("initial-test-grant"),
            LIFETIME,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn sessions_restore_bound_identity_and_rotate_one_grant() {
    let db = Database::start().await;
    let first = sessions(&db, "client_observability").await;
    let handle = create(&first).await;
    drop(first);
    let first = sessions(&db, "client_observability").await;
    let second = sessions(&db, "client_observability").await;
    let other = sessions(&db, "client_other").await;
    let other_issuer =
        sessions_for_issuer(&db, "client_observability", "https://other-auth.test").await;
    let raw = db
        .client()
        .await
        .query_one(
            "SELECT handle_digest, sealed_grant FROM o11y_state_browser_sessions",
            &[],
        )
        .await
        .unwrap();
    let digest: Vec<u8> = raw.get(0);
    let sealed: Vec<u8> = raw.get(1);
    assert_eq!(digest, Sha256::digest(handle.as_bytes()).as_slice());
    assert_ne!(digest, handle.as_bytes());
    assert!(!sealed.windows(18).any(|part| part == b"initial-test-grant"));
    let restored = BrowserSessionHandle::from_bytes(*handle.as_bytes());
    assert!(matches!(
        other.claim_refresh(&restored).await,
        Err(DomainError::NotFound)
    ));
    assert!(other.logout(&restored).await.unwrap().is_none());
    assert!(matches!(
        other_issuer.claim_refresh(&restored).await,
        Err(DomainError::NotFound)
    ));

    let (left, right) = tokio::join!(
        first.claim_refresh(&handle),
        second.claim_refresh(&restored)
    );
    let claim = match (left, right) {
        (Ok(claim), Err(DomainError::Conflict)) | (Err(DomainError::Conflict), Ok(claim)) => claim,
        _ => panic!("a single process must claim the grant"),
    };
    assert_eq!(claim.user_id().as_str(), "user_alex");
    assert_eq!(claim.organization_id().as_str(), "org_spiral");
    assert_eq!(claim.grant().expose_secret(), "initial-test-grant");
    let removed: Option<Vec<u8>> = db
        .client()
        .await
        .query_one("SELECT sealed_grant FROM o11y_state_browser_sessions", &[])
        .await
        .unwrap()
        .get(0);
    assert!(removed.is_none());
    let replacement = SecretString::from("rotated-test-grant");
    assert_eq!(
        other.finish_refresh(&claim, &replacement).await,
        Err(DomainError::NotFound)
    );
    assert_eq!(
        other_issuer.finish_refresh(&claim, &replacement).await,
        Err(DomainError::NotFound)
    );
    first.finish_refresh(&claim, &replacement).await.unwrap();
    second.invalidate_refresh(&claim).await.unwrap();
    assert_eq!(
        second
            .logout(&restored)
            .await
            .unwrap()
            .unwrap()
            .expose_secret(),
        "rotated-test-grant",
    );
    assert!(matches!(
        first.claim_refresh(&handle).await,
        Err(DomainError::NotFound)
    ));
}

#[tokio::test]
async fn logout_expiry_and_abandoned_attempts_never_reissue_a_grant() {
    let db = Database::start().await;
    let store = sessions(&db, "client_observability").await;
    let other = sessions(&db, "client_other").await;
    let logout = create(&store).await;
    let logged_out = store.claim_refresh(&logout).await.unwrap();
    assert!(store.logout(&logout).await.unwrap().is_none());
    let replacement = SecretString::from("replacement");
    assert_eq!(
        store.finish_refresh(&logged_out, &replacement).await,
        Err(DomainError::NotFound)
    );

    let invalidated = create(&store).await;
    let failed = store.claim_refresh(&invalidated).await.unwrap();
    store.invalidate_refresh(&failed).await.unwrap();
    assert!(matches!(
        store.claim_refresh(&invalidated).await,
        Err(DomainError::NotFound)
    ));

    let expired = create(&store).await;
    let abandoned = create(&store).await;
    let active = create(&store).await;
    let other_expired = create(&other).await;
    let late = store.claim_refresh(&abandoned).await.unwrap();
    let client = db.client().await;
    client.execute(
        "UPDATE o11y_state_browser_sessions SET expires_at = clock_timestamp() - interval '1 second'
         WHERE handle_digest IN ($1, $2)",
        &[&Sha256::digest(expired.as_bytes()).as_slice(), &Sha256::digest(other_expired.as_bytes()).as_slice()],
    ).await.unwrap();
    client.execute(
        "UPDATE o11y_state_browser_sessions SET claim_until = clock_timestamp() - interval '1 second'
         WHERE handle_digest = $1",
        &[&Sha256::digest(abandoned.as_bytes()).as_slice()],
    ).await.unwrap();
    assert!(matches!(
        store.claim_refresh(&expired).await,
        Err(DomainError::NotFound)
    ));
    assert!(matches!(
        store.claim_refresh(&abandoned).await,
        Err(DomainError::NotFound)
    ));
    assert_eq!(
        store.finish_refresh(&late, &replacement).await,
        Err(DomainError::NotFound)
    );
    assert_eq!(store.purge_expired(0).await, Err(DomainError::Invalid));
    assert_eq!(store.purge_expired(1).await.unwrap(), 1);
    assert_eq!(store.purge_expired(10).await.unwrap(), 1);
    assert_eq!(store.purge_expired(10).await.unwrap(), 0);
    assert_eq!(other.purge_expired(10).await.unwrap(), 1);
    assert!(store.claim_refresh(&active).await.is_ok());
}

#[tokio::test]
async fn ciphertext_cannot_move_between_sessions_or_identities() {
    let db = Database::start().await;
    let store = sessions(&db, "client_observability").await;
    let other = sessions(&db, "client_other").await;
    let first = create(&store).await;
    let second = create(&store).await;
    let third = create(&other).await;
    let client = db.client().await;
    let first_digest = Sha256::digest(first.as_bytes());
    let second_digest = Sha256::digest(second.as_bytes());
    let third_digest = Sha256::digest(third.as_bytes());
    client
        .execute(
            "UPDATE o11y_state_browser_sessions s SET sealed_grant = origin.sealed_grant
         FROM o11y_state_browser_sessions origin
         WHERE origin.handle_digest = $1 AND s.handle_digest IN ($2, $3)",
            &[
                &first_digest.as_slice(),
                &second_digest.as_slice(),
                &third_digest.as_slice(),
            ],
        )
        .await
        .unwrap();
    assert!(matches!(
        store.claim_refresh(&second).await,
        Err(DomainError::Invalid)
    ));
    assert!(matches!(
        other.claim_refresh(&third).await,
        Err(DomainError::Invalid)
    ));
    let original_context: Vec<u8> = client
        .query_one(
            "SELECT context_digest FROM o11y_state_browser_sessions WHERE handle_digest = $1",
            &[&first_digest.as_slice()],
        )
        .await
        .unwrap()
        .get(0);
    client.execute(
        "UPDATE o11y_state_browser_sessions s SET context_digest = other.context_digest
         FROM o11y_state_browser_sessions other WHERE s.handle_digest = $1 AND other.handle_digest = $2",
        &[&first_digest.as_slice(), &third_digest.as_slice()],
    ).await.unwrap();
    assert!(matches!(
        other.claim_refresh(&first).await,
        Err(DomainError::Invalid)
    ));
    client.execute(
        "UPDATE o11y_state_browser_sessions SET context_digest = $2, organization_id = 'org_other' WHERE handle_digest = $1",
        &[&first_digest.as_slice(), &original_context],
    ).await.unwrap();
    assert!(matches!(
        store.claim_refresh(&first).await,
        Err(DomainError::Invalid)
    ));
    client.execute(
        "UPDATE o11y_state_browser_sessions SET organization_id = 'org_spiral', user_id = 'user_someone_else' WHERE handle_digest = $1",
        &[&first_digest.as_slice()],
    ).await.unwrap();
    assert!(matches!(
        store.claim_refresh(&first).await,
        Err(DomainError::Invalid)
    ));
}
