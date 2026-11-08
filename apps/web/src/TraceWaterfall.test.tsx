// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Theme } from "@spiraldb/react/theme";
import type { Objects } from "@o11y/api";
import { TraceWaterfall } from "./trace-waterfall.tsx";
import { prepareTraceWaterfall } from "./trace-waterfall-model.ts";

const trace = "1234567890abcdef1234567890abcdef";
const id = (value: number) => value.toString(16).padStart(16, "0");
function span(
  index: number,
  overrides: Partial<Objects.O11ySpanRow> = {},
): Objects.O11ySpanRow {
  return {
    traceId: trace,
    spanId: id(index),
    parentSpanId: "",
    name: `operation ${index}`,
    serviceName: "checkout",
    startTimeUnixNano: "18446744073709551610",
    endTimeUnixNano: "18446744073709551615",
    ingestedAtUnixNano: "1",
    kind: 1,
    flags: 0,
    ...overrides,
  };
}
afterEach(cleanup);
function show(
  spans: Objects.O11ySpanRow[],
  truncation?: Objects.O11yTraceTruncation,
) {
  return render(
    <Theme>
      <TraceWaterfall spans={spans} traceId={trace} truncation={truncation} />
    </Theme>,
  );
}
it("retains exact u64/nanosecond intervals while converting only bounded relative geometry", () => {
  const source = [
    span(1),
    span(2, {
      parentSpanId: id(1),
      startTimeUnixNano: "18446744073709551611",
      endTimeUnixNano: "18446744073709551612",
    }),
  ];
  const model = prepareTraceWaterfall(source, trace);
  expect(model.origin).toBe(18446744073709551610n);
  expect(model.extent).toBe(5n);
  expect(
    model.rows.map((row) => [row.sourceIndex, row.depth, row.x, row.width]),
  ).toEqual([
    [0, 0, 0, 1000],
    [1, 1, 200, 200],
  ]);
  expect(model.rows[1].end! - model.rows[1].start!).toBe(1n);
  show(source);
  expect(screen.getByText("18446744073709551610")).toBeTruthy();
  expect(
    screen.getByRole("img").querySelectorAll("rect.trace-waterfall-bar"),
  ).toHaveLength(2);
  expect(screen.getByRole("img").textContent).toContain("duration 1 ns");
  expect(source[1].parentSpanId).toBe(id(1));
});
it("retains duplicate IDs as separate rows and detaches their ambiguous children and missing parents", () => {
  const model = prepareTraceWaterfall(
    [
      span(1),
      span(1),
      span(2, { parentSpanId: id(1) }),
      span(3, { parentSpanId: id(99) }),
    ],
    trace,
  );
  expect(model.rows.map((row) => row.sourceIndex)).toEqual([0, 1, 2, 3]);
  expect(model.rows.map((row) => row.relationship)).toEqual([
    "No parent ID",
    "No parent ID",
    "Ambiguous parent ID",
    "Missing parent",
  ]);
  expect(model.rows.map((row) => row.depth)).toEqual([0, 0, 0, 0]);
  expect(model.duplicates).toBe(2);
  show(
    model.rows.map((row) => row.span),
    "spans",
  );
  expect(
    screen.getByRole("img").querySelectorAll("g[data-source-row]"),
  ).toHaveLength(4);
  expect(screen.getByText(/lookup is limited by span count/)).toBeTruthy();
  expect(screen.getByText("Ambiguous parent ID")).toBeTruthy();
  expect(screen.getByText("Missing parent")).toBeTruthy();
});
it("detaches self-cycles, longer cycles and every descendant with cyclic ancestry", () => {
  const model = prepareTraceWaterfall(
    [
      span(1, { parentSpanId: id(2) }),
      span(2, { parentSpanId: id(1) }),
      span(3, { parentSpanId: id(2) }),
      span(4, { parentSpanId: id(4) }),
    ],
    trace,
  );
  expect(model.rows.map((row) => row.relationship)).toEqual([
    "Cycle",
    "Cycle",
    "Cyclic ancestry",
    "Cycle",
  ]);
  expect(model.rows.every((row) => row.depth === 0)).toBe(true);
  expect(model.rows.map((row) => row.sourceIndex)).toEqual([0, 1, 2, 3]);
});
it("caps chain indentation and preparation without recursion or silently dropping extra rows", () => {
  const source = Array.from({ length: 1001 }, (_, index) =>
    span(index + 1, { parentSpanId: index ? id(index) : "" }),
  );
  const model = prepareTraceWaterfall(source, trace);
  expect(model.rows).toHaveLength(1000);
  expect(model.excess).toBe(1);
  expect(model.depthCapped).toBe(967);
  expect(Math.max(...model.rows.map((row) => row.depth))).toBe(32);
  expect(model.rows[999].sourceIndex).toBe(999);
  const cycle = prepareTraceWaterfall(
    Array.from({ length: 1000 }, (_, index) =>
      span(index + 1, { parentSpanId: id(((index + 1) % 1000) + 1) }),
    ),
    trace,
  );
  expect(cycle.rows).toHaveLength(1000);
  expect(
    cycle.rows.every((row) => row.relationship === "Cycle" && row.depth === 0),
  ).toBe(true);
  show(source);
  expect(screen.getByText(/Only the first 1,000 returned rows/)).toBeTruthy();
  expect(
    screen.getByRole("img").querySelectorAll("g[data-source-row]"),
  ).toHaveLength(100);
  expect(screen.getByText(/Waterfall rows 1–100 of 1000/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Next waterfall page" }));
  expect(screen.getByText(/Waterfall rows 101–200 of 1000/)).toBeTruthy();
  expect(
    screen
      .getByRole("img")
      .querySelector("g[data-source-row]")
      ?.getAttribute("data-source-row"),
  ).toBe("101");
});
it("marks zero, malformed, out-of-range and inverted timestamps without unsafe numeric coercion", () => {
  const source = [
    span(1, { startTimeUnixNano: "0" }),
    span(2, { startTimeUnixNano: "bad" }),
    span(3, { endTimeUnixNano: "18446744073709551616" }),
    span(4, { startTimeUnixNano: "3", endTimeUnixNano: "2" }),
    span(5, { startTimeUnixNano: "9", endTimeUnixNano: "9" }),
  ];
  const model = prepareTraceWaterfall(source, trace);
  expect(model.invalidTiming).toBe(4);
  expect(model.rows.slice(0, 4).every((row) => row.x === undefined)).toBe(true);
  expect(model.origin).toBe(9n);
  expect(model.extent).toBe(0n);
  show(source);
  expect(screen.getByText(/4 rows have no usable timing/)).toBeTruthy();
  expect(
    screen.getByRole("img").querySelectorAll("line.trace-waterfall-marker"),
  ).toHaveLength(1);
  expect(screen.getByRole("img").textContent).toContain("duration 0 ns");
});
it("quantizes huge extents, retaining tiny spans as disclosed minimum-size markers", () => {
  const model = prepareTraceWaterfall(
    [
      span(1, {
        startTimeUnixNano: "1",
        endTimeUnixNano: "18446744073709551615",
      }),
      span(2, { startTimeUnixNano: "2", endTimeUnixNano: "3" }),
    ],
    trace,
  );
  expect(model.extent).toBe(18446744073709551614n);
  expect(model.rows[1].end! - model.rows[1].start!).toBe(1n);
  expect(
    model.rows.every(
      (row) => Number.isFinite(row.x) && Number.isFinite(row.width),
    ),
  ).toBe(true);
  show(model.rows.map((row) => row.span));
  expect(screen.getByText(/1 spans use minimum-size markers/)).toBeTruthy();
  expect(screen.getByRole("img").textContent).toContain("duration 1 ns");
});
it("does not attach or position records belonging to a different trace or invalid identifiers", () => {
  const model = prepareTraceWaterfall(
    [
      span(1),
      span(2, { traceId: "f".repeat(32), parentSpanId: id(1) }),
      span(0),
    ],
    trace,
  );
  expect(model.rows[1].relationship).toBe("Different trace ID");
  expect(model.rows[2].relationship).toBe("Invalid identifiers");
  expect(model.rows[1].x).toBeUndefined();
  expect(model.rows[2].x).toBeUndefined();
});

it("handles empty or entirely unpositionable snapshots without a fabricated time domain", () => {
  expect(prepareTraceWaterfall([], trace).rows).toEqual([]);
  show([span(1, { startTimeUnixNano: "0", endTimeUnixNano: "0" })]);
  expect(
    screen.getByText("No valid nonzero timing is available."),
  ).toBeTruthy();
  expect(
    screen
      .getByRole("img")
      .querySelectorAll(
        "rect.trace-waterfall-bar, line.trace-waterfall-marker",
      ),
  ).toHaveLength(0);
});
