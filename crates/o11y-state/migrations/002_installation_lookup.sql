-- Existing installations upgrade through the same checksum-verified runner.
CREATE INDEX o11y_state_sinks_installation ON o11y_state_sinks(organization_id, installation_id, sink_id);
