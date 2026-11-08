-- Rule identities remain reserved after deletion. Definitions are append-only relational
-- revisions; evaluation state is a separate versioned, bounded codec.
CREATE TABLE o11y_state_rules (
    rule_id uuid PRIMARY KEY,
    sink_id uuid NOT NULL REFERENCES o11y_state_sinks(sink_id),
    current_revision bigint NOT NULL CHECK (current_revision > 0),
    is_deleted boolean NOT NULL DEFAULT false,
    next_evaluation_at_ms bigint NOT NULL CHECK (next_evaluation_at_ms >= 0),
    evaluation_codec integer NOT NULL CHECK (evaluation_codec = 1),
    evaluation_payload bytea NOT NULL CHECK (octet_length(evaluation_payload) <= 2097152),
    lease_token uuid,
    lease_until_ms bigint,
    evaluation_time_ms bigint,
    missed_slots bigint,
    CHECK ((lease_token IS NULL AND lease_until_ms IS NULL AND evaluation_time_ms IS NULL AND missed_slots IS NULL)
        OR (lease_token IS NOT NULL AND lease_until_ms IS NOT NULL AND evaluation_time_ms IS NOT NULL AND missed_slots IS NOT NULL AND lease_until_ms >= 0 AND evaluation_time_ms >= 0 AND missed_slots >= 0))
);
CREATE INDEX o11y_state_rules_due ON o11y_state_rules(next_evaluation_at_ms) WHERE NOT is_deleted;
CREATE INDEX o11y_state_rules_sink ON o11y_state_rules(sink_id) WHERE NOT is_deleted;
CREATE TABLE o11y_state_rule_revisions (
    rule_id uuid NOT NULL REFERENCES o11y_state_rules(rule_id),
    revision bigint NOT NULL CHECK (revision > 0),
    name text NOT NULL,
    metric_name text NOT NULL,
    service_name text,
    query text NOT NULL,
    interval_seconds integer NOT NULL CHECK (interval_seconds > 0),
    for_seconds integer NOT NULL CHECK (for_seconds >= 0),
    is_enabled boolean NOT NULL,
    PRIMARY KEY (rule_id, revision)
);
