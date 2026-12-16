-- Display names of Project sinks. A Project sink lives in Spiral: its Tables are named after
-- its tag in its Project, and this row only names it for the installation. Rows are created
-- with a generated name when the app first sees the sink and renamed in place.
CREATE TABLE o11y_state_project_sinks (
    organization_id text NOT NULL,
    installation_id text NOT NULL,
    project_id text NOT NULL CHECK (octet_length(project_id) BETWEEN 1 AND 256),
    tag text NOT NULL CHECK (tag ~ '^[a-z0-9]{4}$'),
    name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 256),
    created_at_ms bigint NOT NULL CHECK (created_at_ms >= 0),
    PRIMARY KEY (organization_id, installation_id, project_id, tag)
);
