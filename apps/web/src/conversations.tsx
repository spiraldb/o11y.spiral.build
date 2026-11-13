import { Fragment, useId, useState } from "react";
import type { Objects } from "@o11y/api";
import { Button, Callout, TextField } from "@spiraldb/react/controls";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { compactTime, severityLabel } from "./log-table.tsx";
import type { LogCorrelationSelection } from "./log-correlation.ts";
import { bestLogTime } from "./log-time.ts";
import { LogRecordPanel } from "./log-otlp.tsx";
import { TimeRange } from "./query-bar.tsx";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";
import { PageActions } from "./shell.tsx";
import "./conversations.css";

function windowEndingNow(minutes: number) {
  const end = BigInt(Date.now()) * 1_000_000n;
  return {
    startTimeUnixNano: String(end - BigInt(minutes) * 60_000_000_000n),
    endTimeUnixNano: String(end),
  };
}

function selectedWindow(minutes: number, day: string) {
  if (minutes) return windowEndingNow(minutes);
  const start = BigInt(Date.parse(day + "T00:00:00Z")) * 1_000_000n;
  return {
    startTimeUnixNano: String(start),
    endTimeUnixNano: String(start + 86_400_000_000_000n),
  };
}

function mergeGroups(result: Objects.O11yListConversationsResponse) {
  type Group = { id: string; last: bigint; logs?: string; spans?: string };
  const groups = new Map<string, Group>();
  for (const signal of ["logs", "spans"] as const) {
    for (const row of result[signal]?.groups ?? []) {
      const id = row.conversationId;
      const group = groups.get(id) ?? { id, last: 0n };
      group[signal] = row.rows;
      const last = BigInt(row.lastSeenUnixNano);
      if (last > group.last) group.last = last;
      groups.set(id, group);
    }
  }
  return Array.from(groups.values()).sort((a, b) =>
    a.last === b.last ? a.id.localeCompare(b.id) : a.last > b.last ? -1 : 1,
  );
}

function groupTraces(spans: Objects.O11ySpanRow[], logs: Objects.O11yLogRow[]) {
  const traces = new Map<
    string,
    {
      spans: number;
      logs: number;
      first?: bigint;
      operation?: string;
      root?: boolean;
    }
  >();
  function groupAt(traceId: string, unixNano?: string) {
    let group = traces.get(traceId);
    if (!group) {
      group = { spans: 0, logs: 0 };
      traces.set(traceId, group);
    }
    if (unixNano && unixNano !== "0") {
      const time = BigInt(unixNano);
      if (group.first === undefined || group.first > time) group.first = time;
    }
    return group;
  }
  for (const span of spans) {
    if (!validTrace(span.traceId)) continue;
    const group = groupAt(span.traceId, span.startTimeUnixNano);
    group.spans++;
    const root = !span.parentSpanId || /^0+$/.test(span.parentSpanId);
    if (!group.operation || (root && !group.root)) {
      group.operation = span.name;
      group.root = root;
    }
  }
  for (const log of logs) {
    if (!validTrace(log.traceId)) continue;
    const time = bestLogTime(log);
    groupAt(log.traceId, time.kind === "known" ? time.unixNano : undefined)
      .logs++;
  }
  return Array.from(traces).sort(([a, left], [b, right]) => {
    if (left.first === right.first) return a.localeCompare(b);
    if (left.first === undefined) return 1;
    if (right.first === undefined) return -1;
    return left.first < right.first ? -1 : 1;
  });
}

function validTrace(id: string) {
  return /^[0-9a-f]{32}$/i.test(id) && !/^0+$/.test(id);
}

type Props = {
  runtime: BrowserRuntime;
  sink: Objects.O11ySink;
  onTraceSelected?: (trace: string) => void;
  onLogsSelected: (selection: LogCorrelationSelection) => void;
};

export function ConversationsExplorer({
  runtime,
  sink,
  onTraceSelected,
  onLogsSelected,
}: Props) {
  const form = useId();
  const [minutes, setMinutes] = useState(60);
  const [window, setWindow] = useState(() => windowEndingNow(60));
  const [day, setDay] = useState(() => new Date().toISOString().slice(0, 10));
  const [searchNumber, setSearchNumber] = useState(0);
  const [input, setInput] = useState("");
  const [selected, setSelected] = useState("");
  const [invalid, setInvalid] = useState(false);
  const list = useScopedQuery(
    ["conversations", sink.id, window, searchNumber],
    (signal) => runtime.api.listConversations(sink.id, window, { signal }),
    !selected,
    explicitQueryPolicy,
  );
  const groups = list.data ? mergeGroups(list.data) : [];
  const overflow = list.data?.logs.truncated || list.data?.spans?.truncated;
  function open(id: string) {
    setInvalid(false);
    setInput(id);
    setSelected(id);
  }
  return (
    <section
      className="signal-explorer conversations"
      aria-label="Conversations"
    >
      <form
        id={form}
        className="query-row"
        onSubmit={(event) => {
          event.preventDefault();
          if (new TextEncoder().encode(input).length > 1024) {
            setInvalid(true);
            return;
          }
          setWindow(selectedWindow(minutes, day));
          setSearchNumber((n) => n + 1);
          open(input);
        }}
      >
        <TextField
          aria-label="Conversation ID"
          placeholder="Open a conversation by exact ID"
          value={input}
          spellCheck={false}
          onChange={(e) => setInput(e.target.value)}
        />
        <PageActions>
          <TimeRange>
            <select
              aria-label="Conversation time window"
              value={minutes}
              onChange={(e) => {
                const value = Number(e.target.value);
                setMinutes(value);
                setWindow(selectedWindow(value, day));
              }}
            >
              <option value={15}>Last 15 minutes</option>
              <option value={60}>Last hour</option>
              <option value={360}>Last 6 hours</option>
              <option value={1440}>Last 24 hours</option>
              <option value={0}>Day (UTC)</option>
            </select>
          </TimeRange>
          {!minutes && (
            <input
              type="date"
              aria-label="Conversation date (UTC)"
              value={day}
              min="1970-01-01"
              max={new Date().toISOString().slice(0, 10)}
              onChange={(e) => {
                if (!e.target.value || !e.target.validity.valid) return;
                setDay(e.target.value);
                setWindow(selectedWindow(0, e.target.value));
              }}
            />
          )}
          <Button type="submit" form={form} variant="primary">
            {input ? "Find conversation" : "Search conversations"}
          </Button>
        </PageActions>
      </form>
      {invalid && (
        <Callout tone="error" title="Conversation ID exceeds 1,024 bytes." />
      )}
      {selected ? (
        <ConversationDetail
          key={JSON.stringify([selected, window, searchNumber])}
          runtime={runtime}
          sink={sink}
          onTraceSelected={onTraceSelected}
          onLogsSelected={onLogsSelected}
          window={window}
          searchNumber={searchNumber}
          id={selected}
          onBack={() => open("")}
        />
      ) : (
        <div className="conversation-content">
          {list.isError ? (
            <Callout tone="error" title="Could not load conversations">
              {errorMessage(list.error)}
            </Callout>
          ) : list.isPending ? (
            <p role="status">Loading conversations…</p>
          ) : (
            <>
              {overflow && (
                <p role="status">
                  Conversation groups were limited. Counts shown are lower
                  bounds. Enter an exact ID to find an unlisted conversation.
                </p>
              )}
              {groups.length ? (
                <table>
                  <caption>Conversations in the selected time window</caption>
                  <thead>
                    <tr>
                      <th>Conversation</th>
                      <th>Last activity (UTC)</th>
                      <th>Spans</th>
                      <th>Logs</th>
                    </tr>
                  </thead>
                  <tbody>
                    {groups.map((group) => (
                      <tr key={group.id}>
                        <td>
                          <button
                            className="conversation-link"
                            onClick={() => open(group.id)}
                          >
                            {group.id}
                          </button>
                        </td>
                        <td>{compactTime(String(group.last))}</td>
                        <td>
                          {group.spans ??
                            (!list.data?.spans || list.data.spans.truncated
                              ? "—"
                              : "0")}
                        </td>
                        <td>
                          {group.logs ??
                            (list.data?.logs.truncated ? "—" : "0")}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              ) : (
                <p>No conversation-tagged spans or logs in this window.</p>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}

function ConversationDetail({
  runtime,
  sink,
  onTraceSelected,
  onLogsSelected,
  window,
  searchNumber,
  id,
  onBack,
}: Props & {
  window: Objects.O11yConversationWindow;
  searchNumber: number;
  id: string;
  onBack: () => void;
}) {
  const [rowId, setRowId] = useState<string>();
  const request = { ...window, conversationId: id };
  const logs = useScopedQuery(
    ["conversation-logs", sink.id, request, searchNumber],
    (signal) =>
      runtime.api.searchLogs(sink.id, { ...request, limit: 200 }, { signal }),
    true,
    explicitQueryPolicy,
  );
  const spans = useScopedQuery(
    ["conversation-spans", sink.id, request, searchNumber],
    (signal) =>
      runtime.api.searchTraces(sink.id, { ...request, limit: 500 }, { signal }),
    !!sink.traces,
    explicitQueryPolicy,
  );
  const rows = (logs.data?.rows ?? [])
    .map((row) => ({ row, time: bestLogTime(row) }))
    .sort((a, b) => {
      const x = a.time.kind === "known" ? BigInt(a.time.unixNano) : 0n;
      const y = b.time.kind === "known" ? BigInt(b.time.unixNano) : 0n;
      return x < y ? -1 : x > y ? 1 : 0;
    });
  const traces = groupTraces(spans.data?.spans ?? [], logs.data?.rows ?? []);
  const pending = logs.isPending || (!!sink.traces && spans.isPending);
  return (
    <div className="conversation-content">
      <button className="conversation-link" onClick={onBack}>
        ← All conversations
      </button>
      <h2>
        Conversation <code>{id}</code>
      </h2>
      {pending && <p role="status">Loading conversation activity…</p>}
      {logs.isError && (
        <Callout tone="error" title="Could not load conversation logs">
          {errorMessage(logs.error)}
        </Callout>
      )}
      {sink.traces && spans.isError && (
        <Callout tone="error" title="Could not load conversation spans">
          {errorMessage(spans.error)}
        </Callout>
      )}
      {(logs.data?.truncation || spans.data?.truncation) && (
        <p role="status">
          Result limit reached. Only the returned activity is shown. Narrow the
          time window for more detail.
        </p>
      )}
      <h3>Traces ({traces.length})</h3>
      {traces.length ? (
        <table>
          <thead>
            <tr>
              <th>Trace ID</th>
              <th>First activity (UTC)</th>
              <th>Operation</th>
              <th>Matching spans</th>
              <th>Matching logs</th>
            </tr>
          </thead>
          <tbody>
            {traces.map(([trace, group]) => (
              <tr key={trace}>
                <td>
                  {onTraceSelected ? (
                    <button
                      className="conversation-link"
                      onClick={() => onTraceSelected(trace)}
                    >
                      {trace}
                    </button>
                  ) : (
                    <code>{trace}</code>
                  )}
                </td>
                <td>
                  {group.first === undefined
                    ? "Unknown"
                    : compactTime(String(group.first))}
                </td>
                <td>{group.operation ?? "Referenced by log"}</td>
                <td>{group.spans}</td>
                <td>
                  {group.logs}{" "}
                  <button
                    className="conversation-link"
                    aria-label={`Open logs for trace ${trace}`}
                    onClick={() =>
                      onLogsSelected({
                        ...window,
                        invocation: crypto.randomUUID(),
                        kind: "trace",
                        traceId: trace,
                        notes: [
                          "Showing logs linked to this trace in the selected conversation window, including logs without a conversation ID.",
                        ],
                      })
                    }
                  >
                    Logs for trace
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : (
        !pending &&
        !logs.isError &&
        !spans.isError && <p>No linked traces in this window.</p>
      )}
      <h3>Logs ({rows.length})</h3>
      {rows.length ? (
        <table>
          <thead>
            <tr>
              <th>Time (UTC)</th>
              <th>Level</th>
              <th>Service</th>
              <th>Event or message</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ row, time }) => (
              <Fragment key={row.rowId}>
                <tr>
                  <td>
                    {time.kind === "known"
                      ? compactTime(time.unixNano)
                      : "Unknown"}
                  </td>
                  <td>{severityLabel(row.severityNumber)}</td>
                  <td>{row.serviceName}</td>
                  <td>
                    <button
                      className="conversation-link"
                      aria-expanded={row.rowId === rowId}
                      onClick={() =>
                        setRowId(row.rowId === rowId ? undefined : row.rowId)
                      }
                    >
                      {row.bodyText || row.eventName || "Inspect log"}
                    </button>
                  </td>
                </tr>
                {row.rowId === rowId && logs.data && (
                  <tr>
                    <td colSpan={4}>
                      <section aria-label="Selected log">
                        <h3>Log details</h3>
                        <LogRecordPanel
                          runtime={runtime}
                          sinkId={sink.id}
                          invocation={id}
                          snapshot={logs.data}
                          row={row}
                          onTraceSelected={onTraceSelected}
                        />
                      </section>
                    </td>
                  </tr>
                )}
              </Fragment>
            ))}
          </tbody>
        </table>
      ) : (
        !logs.isPending &&
        !logs.isError && <p>No conversation-tagged logs in this window.</p>
      )}
    </div>
  );
}
