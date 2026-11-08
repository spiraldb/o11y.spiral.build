CREATE TABLE o11y_state_sinks (
    sink_id uuid PRIMARY KEY,
    organization_id text NOT NULL,
    installation_id text NOT NULL,
    current_revision bigint NOT NULL CHECK (current_revision > 0)
);
CREATE TABLE o11y_state_sink_revisions (
    sink_id uuid NOT NULL REFERENCES o11y_state_sinks(sink_id),
    revision bigint NOT NULL CHECK (revision > 0),
    codec_version integer NOT NULL CHECK (codec_version = 1),
    payload bytea NOT NULL,
    PRIMARY KEY (sink_id, revision)
);
-- History is append-only through the adapter. There is intentionally no TTL or GC.
