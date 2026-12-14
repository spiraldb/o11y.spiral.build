-- Spiral Action requests that propose a sink's Table fold and maintenance Automations, and the
-- folds that approved requests reported. Only a recorded fold routes a Table's writes through
-- ingest segments. Rows are retained; a fold is never inferred from a name or signal.
CREATE TABLE o11y_state_ingest_requests (
    request_id uuid PRIMARY KEY,
    sink_id uuid NOT NULL REFERENCES o11y_state_sinks(sink_id),
    idempotency_key text NOT NULL,
    table_ids uuid[] NOT NULL CHECK (cardinality(table_ids) > 0),
    created_at_ms bigint NOT NULL CHECK (created_at_ms >= 0),
    outcome text CHECK (outcome IN ('completed', 'rejected'))
);
CREATE INDEX o11y_state_ingest_requests_sink ON o11y_state_ingest_requests(sink_id, created_at_ms DESC);
CREATE TABLE o11y_state_table_folds (
    table_id uuid PRIMARY KEY,
    sink_id uuid NOT NULL REFERENCES o11y_state_sinks(sink_id),
    request_id uuid NOT NULL REFERENCES o11y_state_ingest_requests(request_id),
    fold_trigger_id uuid NOT NULL,
    maintenance_trigger_id uuid NOT NULL,
    recorded_at_ms bigint NOT NULL CHECK (recorded_at_ms >= 0)
);
CREATE INDEX o11y_state_table_folds_sink ON o11y_state_table_folds(sink_id);
