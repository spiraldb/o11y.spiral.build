# HTTP log columns

New logs Tables declare `http_request_method` (nullable UTF8) and
`http_response_status_code` (nullable Int64) as Spiral Derived Columns. They read the
exact record attribute keys `http.request.method` and `http.response.status_code` from
retained OTLP data. Missing keys and values of another OTLP type are null; strings
are not coerced to integers. Duplicate keys use the first occurrence.

For an existing quiet sink, open **Manage → General → Sink settings** and choose
**Save settings** while active with delegated Table write authority. Saving declares the columns
for existing records as well as future records and accepts their stable column identities.
An incoming publication also declares them under the writer's installation authority, but
an older sink still requires Save before its HTTP explorer features become available. Suspension and producer removals that add no
producer authority remain available during schema-service failures; a combined rename is
allowed. Reactivation or any producer addition still requires schema reconciliation. Historical values are evaluated
immediately after declaration, before any optional physical fill. Searches never
upgrade a Table using a broader credential. Ordinary log searches remain available before declaration. HTTP controls and status
counts remain unavailable until the sink is saved;
absence of the column is not reported as a null status in the data.

Reads use the public SDK to describe the exact Table version and compare the Derived Column
roles, types and accepted identities. Replacing a column assigns a fresh identity and fails
the read until an owner restores the canonical declaration and saves. No read performs a
schema edit or a recipe-validation request. Unavailable functions fail normal execution.

This source preview requires a coordinated app, host and SDK upgrade. The new app reads
older configuration records without accepted IDs. Once a record contains accepted IDs,
older app binaries reject it; mixed-version operation and a binary-only rollback are not
supported. The host/SDK Arrow IPC schema wire change also requires matching versions.

In the log explorer, **Filter** provides exact HTTP method and integer status filters.
**HTTP status** in Field values counts the complete filtered scan, independently of
the returned row limit; selecting a status applies it as a filter. Null statuses are
shown separately and cannot be selected as an equality filter. The record inspector
shows the nullable derived values. Portable views preserve these filters as version 4.

The resource string column editor remains a separate add-only configuration for
custom resource attributes and future accepted requests. It does not backfill older
records. There is no general SPQL expression editor or typed custom promotion form.

This is source behavior. UI transport tests and local source checks do not establish
deployed service or browser qualification.
