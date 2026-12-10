import { AppShell, Page, ThemeSwitch } from "@spiraldb/appkit";

const source = "https://github.com/spiraldb/o11y.spiral.build";
const branch = `${source}/blob/feat/installed-observability`;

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
            Send logs, traces and metrics through a stock OpenTelemetry Collector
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
              In <strong>Create a logs sink</strong>, enter a
              {" "}<strong>Sink name</strong> and choose an approved Project.
            </li>
            <li>
              Enter your producer's Workload ID in
              {" "}<strong>Producer Workload ID</strong>, or leave the field
              empty until the next step. Separate multiple IDs with spaces or
              commas. An empty field admits no producers.
            </li>
            <li>Select <strong>Create sink</strong>.</li>
          </ol>
          <p>
            The app opens the new sink's <strong>Settings</strong> at
            {" "}<strong>Collector</strong>. Under <strong>General</strong>, review its
            Project, branch and logs Table path. Logs are enabled first.
            Select <strong>Enable traces</strong> or
            {" "}<strong>Enable metrics</strong> to add the corresponding Table
            in the same Project before sending those signals.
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
              In <strong>Settings</strong>, open <strong>Collector</strong>.
              Add the producer Workload's <code>work_</code> ID to the sink's
              {" "}<strong>Producer Workload ID</strong> field and save settings.
              The Workload's Organization's app access must admit this application;
              the Workload needs no audience setting of its own.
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
              Use current timestamps and a string log body for your first log: the
              initial results table shows string bodies, and its default window
              covers the last hour.
            </li>
          </ol>
          <p>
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
            Use the time range, <strong>Live</strong> and <strong>Refresh</strong>
            {" "}controls in the header. The address bar keeps the whole view, so
            you can share it.
          </p>
          <p>
            For exact observations or PromQL, switch <strong>Metric view</strong>.
            There, select <strong>Find metric names</strong>
            to discover observed names
            within the chosen time and optional resource-service filters. Choose
            a result to fill the explorer, or enter a known exact metric name.
            Discovery reports limits; it is not a complete catalog of every name.
          </p>
          <p>
            In <strong>Metric view</strong>, use <strong>Raw points</strong> and
            {" "}<strong>Search points</strong> to inspect original observations.
            Select a series to plot; <strong>Point details</strong> retains exact
            integer text and floating-point bit patterns. Missing/stale values
            are gaps, not zero. Raw plots do not compute rates or percentiles.
          </p>
          <p>
            If your operator enables evaluation, choose
            {" "}<strong>Evaluated range</strong>. Enter the raw metric name,
            select <strong>Load metric definition</strong>, then use the offered
            official alias and explicit time bounds, then select
            {" "}<strong>Run evaluated range</strong>. Evaluation
            supports a bounded subset of Prometheus semantics for one raw
            metric. Unsupported input or exceeded budgets fail explicitly;
            raw-point exploration remains available.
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
            This application is in development and is not a deployed hosted
            release. Its intended address is <code>o11y.spiral.build</code>.
            The <a href={source}>source repository</a> contains the development
            branch and setup instructions for your own copy. Building currently
            requires its pinned Spiral SDK source and toolchain; released
            dependencies do not yet cover the complete build.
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
