# HTTP log columns

New logs Tables declare `http_request_method` (nullable UTF8) and
`http_response_status_code` (nullable Int64) as Spiral Derived Columns. They read the
exact record attribute keys `http.request.method` and `http.response.status_code` from
retained OTLP data. Missing keys and values of another OTLP type are null; strings
are not coerced to integers. Duplicate keys use the first occurrence.

Creation, active settings saves and incoming publications add missing HTTP column names
under the caller's existing write authority. Historical values are evaluated immediately,
before any optional physical fill. Suspension and producer removals that add no producer
authority remain available during schema-service failures; reactivation and producer additions
still require ordinary schema reconciliation.

Searches use the current Table's column names and Arrow types. Compatible columns are
available immediately, including on older sinks, without saving configuration. Replacing or
recreating a column with a compatible type changes the values subsequent queries read.
Reads do not edit the schema, compare stored field identities or bind expected recipes.
Missing HTTP columns leave ordinary log searches available; incompatible columns fail with
the ordinary schema error. Unavailable functions fail normal execution.

Update every ScanDAL host before deploying this app version. Existing SDK clients keep
using the established schema wire shapes; the new app requires the additive Table description
API and Derived Columns. Existing names are used as ordinary columns without comparing
their stored or derived role or expression. Duplicate AddDerivedColumn requests and
concurrent schema or publication conflicts fail without retry. Table descriptions carry their
Arrow schema as explicit IPC. The app does not infer writable columns from a legacy schema response.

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
