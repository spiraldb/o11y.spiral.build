CREATE TABLE o11y_state_browser_sessions (
    context_digest bytea NOT NULL CHECK (octet_length(context_digest) = 32),
    handle_digest bytea NOT NULL CHECK (octet_length(handle_digest) = 32),
    user_id text NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 256),
    organization_id text NOT NULL CHECK (octet_length(organization_id) BETWEEN 1 AND 256),
    expires_at timestamptz NOT NULL,
    -- Null after the previous grant has been handed out for its single refresh attempt.
    sealed_grant bytea CHECK (octet_length(sealed_grant) BETWEEN 30 AND 65565),
    claim_id uuid,
    claim_until timestamptz,
    CHECK ((sealed_grant IS NOT NULL AND claim_id IS NULL AND claim_until IS NULL)
        OR (sealed_grant IS NULL AND claim_id IS NOT NULL AND claim_until IS NOT NULL)),
    PRIMARY KEY (context_digest, handle_digest)
);
CREATE INDEX o11y_state_browser_sessions_expiry
    ON o11y_state_browser_sessions (context_digest, LEAST(expires_at, claim_until), handle_digest);
