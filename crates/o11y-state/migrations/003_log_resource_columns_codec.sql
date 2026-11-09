-- New revisions use codec 2; historical codec 1 payloads remain unchanged and readable.
ALTER TABLE o11y_state_sink_revisions
    DROP CONSTRAINT o11y_state_sink_revisions_codec_version_check;
ALTER TABLE o11y_state_sink_revisions
    ADD CONSTRAINT o11y_state_sink_revisions_codec_version_check
    CHECK (codec_version IN (1, 2));
