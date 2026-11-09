-- Infrastructure bootstrap only; application domain migrations are not implemented.
CREATE SCHEMA o11y_migrations;
CREATE TABLE o11y_migrations.applied (
    version integer PRIMARY KEY,
    description text NOT NULL,
    applied_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO o11y_migrations.applied (version, description)
VALUES (1, 'local infrastructure bootstrap; no application domain schema');
