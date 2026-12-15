import { AppShell, Page, ThemeSwitch } from "@spiraldb/appkit";

const source = "https://github.com/spiraldb/o11y.spiral.build";
const branch = `${source}/blob/develop`;

/** The public user guide: appkit's top bar, whose brand links back to the app, and one document page. */
export function Documentation() {
  return (
    <AppShell
      product="Observability"
      homeHref="/"
      actions={<ThemeSwitch includeSystem />}
    >
      <Page
        className="documentation-content"
        title="Collect and explore your telemetry"
        description={
          <p>
            Send logs and metrics through a stock OpenTelemetry Collector
            into your Spiral Organization. A named sink keeps the destinations and
            allowed producers together, so you can return to the same telemetry
            without configuring each search from scratch.
          </p>
        }
      >
        <nav className="documentation-nav" aria-label="User guide">
          <a href="#connect">Connect your Organization</a>
          <a href="#sink">Create a sink</a>
          <a href="#collector">Send telemetry</a>
          <a href="#explore">Explore your data</a>
          <a href="#troubleshooting">Troubleshooting</a>
          <a href="#availability">Availability</a>
        </nav>

        <section id="connect">
          <h2>1. Connect your Organization</h2>
          <p>
            Have a Spiral account, an Organization and a Project ready. You need
            access to the Project, and an Organization owner needs to approve the
            application's installation and Project access.
          </p>
          <ol>
            <li>Open the app and select <strong>Sign in with Spiral</strong>.</li>
            <li>
              To use a different Organization, select
              {" "}<strong>Switch organization</strong> in the account menu and
              choose it in Spiral.
            </li>
            <li>
              If you see <strong>Install Observability</strong>, select
              {" "}<strong>Open installation setup</strong>. Review the app and
              Projects in Spiral, then approve the installation or request an
              owner's approval. If Studio opens the application list, choose
              {" "}<strong>Install application</strong> and enter the client ID
              shown on the Observability setup screen.
            </li>
            <li>
              Return to the app and select <strong>Recheck access</strong>.
              <strong> Waiting for approval</strong> means an owner still needs
              to approve the request. Returning from setup alone does not approve it.
            </li>
          </ol>
          <p>
            Your Project choices follow both your permissions and the
            installation's approved access. Organization membership alone does
            not grant Project access. In <strong>Settings</strong>, under <strong>General</strong>, use
            {" "}<strong>Configure access</strong> to review an active
            installation, then recheck access after changes.
          </p>
        </section>

        <section id="sink">
          <h2>2. Create a named sink</h2>
          <ol>
            <li>
              With no sinks, the app opens <strong>Create a logs sink</strong>.
              To add another sink, open the sink menu in the top bar and
              select <strong>New sink</strong>.
            </li>
            <li>
              Enter a <strong>Sink name</strong> and select <strong>Choose Project in Spiral</strong>.
              Pick an existing Project or create one if your permissions allow it.
              Approve the choice and return to confirm the destination.
            </li>
            <li>
              Select <strong>Create sink</strong>. The new sink accepts no
              producers until you allow a Workload.
            </li>
          </ol>
          <p>
            The app opens <strong>Settings</strong> at <strong>Collector</strong>.
            Logs are enabled first. To add a metrics Table in the same Project,
            select <strong>Enable metrics</strong> under <strong>General</strong>
            {" "}and return to <strong>Collector</strong>.
          </p>
          <p>
            In <strong>Settings</strong>, <strong>General</strong> lets you edit
            the name, allowed producers or <strong>Intake state</strong>, then select
            {" "}<strong>Save settings</strong>. Suspending intake stops new
            telemetry; it keeps the existing data in your Project.
          </p>
        </section>

        <section id="collector">
          <h2>3. Connect a producer and send telemetry</h2>
          <p>
            The Collector uses a dedicated Spiral Workload credential.
            An administrator registers the Workload's public key in Spiral.
            The Collector needs the private key in its secret mount.
          </p>
          <ol>
            <li>
              Optionally select <strong>Set up ingest</strong> under
              {" "}<strong>Collector</strong>. Review the Tables and schedules
              in Studio, approve and return. Scheduled Tables publish accepted
              rows to main every minute. Other Tables publish each request directly.
            </li>
            <li>
              Enter the producer's <code>work_</code> ID under
              {" "}<strong>Collector Workload ID</strong> and select
              {" "}<strong>Allow Collector</strong>. Manage additional Workloads
              in <strong>General</strong>. The Workload's Organization needs
              to allow access to this application.
            </li>
            <li>
              Generate an RSA key in PEM format and register its public half
              on the Workload in Spiral. Mount the private key read-only at
              {" "}<code>/etc/otelcol/collector.pem</code>. Give the Collector's
              user permission to read it.
            </li>
            <li>
              Select <strong>Copy Collector configuration</strong> and use it
              with OpenTelemetry Collector Contrib <code>v0.165.0</code>. Set
              {" "}<code>SPIRAL_WORKLOAD_KEY_ID</code> in the Collector's
              environment to the registered key ID. If the configuration
              references <code>SPIRAL_WORKLOAD_ID</code>, set it to the allowed
              Workload ID to use. Recopy the configuration after enabling
              another signal so its pipeline is included.
            </li>
            <li>
              Point your instrumented service's OTLP exporter at the Collector.
              The snippet listens on loopback port <code>4317</code> for gRPC
              and <code>4318</code> for HTTP. Send a request through your service
              to generate telemetry, with a recognizable <code>service.name</code>.
              Use current timestamps and a string log body for your first log.
            </li>
            <li>
              Select <strong>Verify data</strong> to check each enabled signal
              for records from the last 15 minutes. Open the results and look
              for your service to confirm the new producer sent the data.
            </li>
          </ol>
          <p>
            The <strong>Coding agent</strong> tab offers a setup prompt for
            local testing. Keep private keys out of prompts and source control.
            The copied configuration forwards uncompressed OTLP HTTP to the app
            and disables its local export queue. It is a minimal forwarding
            setup. If your service or Collector runs in a different container or
            host, configure receiver networking and access deliberately; a
            loopback listener is not reachable from another host.
          </p>
          <p>
            Keep TLS verification enabled. The Collector's
            {" "}<code>oauth2client</code> extension signs an assertion for
            Spiral's token endpoint and requests a token for this sink. The
            extension obtains a fresh token when needed. The
            {" "}<a href={`${branch}/docs/collector-credentials.md`}>credential guide</a>
            {" "}covers key registration, token exchange and older Collectors.
          </p>
          <p>
            Success means your emitted records appear in a search below. Check
            Collector export errors as well as its receiver: queue acceptance,
            when you configure a queue, is not proof of publication.
          </p>
        </section>

        <section id="explore">
          <h2>4. Explore your data</h2>
          <p>
            Copy the browser URL to share a link to the selected sink and view.
            The recipient signs in with Spiral and needs access to the sink.
          </p>
          <h3>Logs</h3>
          <p>
            Select <strong>Logs</strong> and choose a <strong>Time window</strong>.
            Type literal, case-sensitive message text in the search field, or
            open <strong>Filter</strong> to set an exact <strong>Service
            name</strong> or minimum severity. Results update as you type or
            change a filter; select <strong>Search logs</strong> to run again
            with the current time. Start with the service name you just
            emitted and a window covering that request. Active filters show as
            tokens in the search field; remove one with its ×. Zooming into the
            volume chart shows its exact range in the time picker; choose a
            preset to widen it again.
          </p>
          <p>
            Select a log message to open <strong>Record details</strong> with
            its original timestamps and identifiers. Open
            {" "}<strong>Filter</strong> to search by exact IDs,
            filter resource columns or lower the default limit of 2,000 rows.
            When traces are enabled, a record with a trace ID can open the
            matching trace.
            Results are newest first from one committed Table version.
            A limit message means more, older rows may match.
          </p>
          <h3>Traces</h3>
          <p>
            Traces are available only on sinks that already have a spans Table.
            Select <strong>Traces</strong>, choose a time window, open
            {" "}<strong>Filter</strong> to set a service name or span limit,
            and select <strong>Search spans</strong>. To open one trace, paste
            a nonzero 32-character hexadecimal ID into the search field and
            select <strong>Find trace</strong>. Inspect the waterfall and span
            details. Trace and span actions can open matching logs.
          </p>
          <p>
            Sampling, late spans and result limits can leave missing parents.
            Returned spans are a bounded view, not a guarantee of a complete trace.
          </p>
          <h3>Metrics</h3>
          <p>
            <strong>Metrics</strong> opens in the <strong>Explorer</strong>.
            Choose a metric, add tag filters such as <code>service.name:checkout</code>
            {" "}(choose <strong>Exclude these values</strong> to negate one), pick
            how series combine and which tags to group by, and the chart updates.
            Select <strong>Add query</strong> to graph more metrics on the same chart,
            and <strong>Add formula</strong> to combine them by letter, such as
            {" "}<code>a / b * 100</code>; select a row's letter to show or hide it.
            Drag across the chart to zoom in, and use the browser's Back to zoom out.
            Select a legend row to show only that line. Use the time range,
            {" "}<strong>Live</strong> and <strong>Refresh</strong> controls in the
            header. The address bar keeps the whole view, so you can share it.
          </p>
        </section>

        <section id="troubleshooting">
          <h2>When a step does not work</h2>
          <dl>
            <dt>Sign-in is unavailable</dt>
            <dd>
              Ask the operator to configure the registered Application and exact
              callback address. This page remains readable without signing in.
            </dd>
            <dt>The Project is missing or access is denied</dt>
            <dd>
              Check your own Project access and the installation's approved
              Projects. Use <strong>Configure access</strong> and
              {" "}<strong>Recheck access</strong>. Missing and inaccessible
              resources share the same public error.
            </dd>
            <dt>Collector setup says “Set a public ingest address”</dt>
            <dd>
              The operator needs to configure the deployment's public HTTPS
              ingest address. Sign-in and exploration can continue over local
              HTTP, but Collectors cannot send to that address.
            </dd>
            <dt>The Collector reports unauthorized exports</dt>
            <dd>
              Check that the configuration's <code>resource</code> is the
              application audience from Collector setup. Check the allowed Workload ID, registered
              key ID and private key mount. Review the Collector's token
              exchange errors. An invalid credential can cause a permanent
              export rejection, and fixing it does not replay data the
              Collector already dropped.
            </dd>
            <dt>A search returns no matches</dt>
            <dd>
              Check the selected sink, enabled signal, time window and exact
              service name. Generate a new recognizable record and check the
              Collector's exporter. Empty results alone do not establish ingestion.
            </dd>
            <dt>A save conflicts or a request is temporarily unavailable</dt>
            <dd>
              Reload the sink before editing against its new revision. For a
              temporary dependency or capacity failure, wait and retry; keep the
              original settings when retrying a creation request with an uncertain result.
            </dd>
          </dl>
        </section>

        <section id="availability">
          <h2>Availability and your own copy</h2>
          <p>
            To contribute or run your own copy, see the
            {" "}<a href={source}>source repository</a>. Repository access is
            required. Building currently requires the pinned Spiral SDK source
            and toolchain.
          </p>
          <p>
            Operators can follow <a href={`${branch}/apps/web/README.md`}>web
            setup</a> and <a href={`${branch}/docs/runtime.md`}>runtime
            configuration</a>.
          </p>
        </section>
        <footer className="documentation-footer">
          <a href="https://opentelemetry.io/docs/collector/">OpenTelemetry Collector documentation</a>
        </footer>
      </Page>
    </AppShell>
  );
}
