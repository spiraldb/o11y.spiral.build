import { expect, it } from "vitest";
import type { Objects } from "@o11y/api";
import {
  correlationIds,
  logsForSpan,
  logsForTrace,
} from "./log-correlation.ts";
const trace = "1234567890abcdef1234567890abcdef",
  id = "1234567890abcdef";
function span(
  overrides: Partial<Objects.O11ySpanRow> = {},
): Objects.O11ySpanRow {
  return {
    traceId: trace,
    spanId: id,
    parentSpanId: "",
    name: "op",
    kind: 1,
    flags: 0,
    startTimeUnixNano: "1700000000000000001",
    endTimeUnixNano: "1700000000000000009",
    ingestedAtUnixNano: "1",
    ...overrides,
  };
}
it("validates exact byte-width nonzero IDs and span-with-trace while normalizing hexadecimal case", () => {
  expect(correlationIds(` ${trace.toUpperCase()} `, id.toUpperCase())).toEqual({
    traceId: trace,
    spanId: id,
  });
  expect(correlationIds("", "")).toEqual({
    traceId: undefined,
    spanId: undefined,
  });
  for (const value of [
    "0".repeat(32),
    "g".repeat(32),
    "f".repeat(31),
    "f".repeat(33),
  ])
    expect(() => correlationIds(value, "")).toThrow(/trace ID/);
  for (const value of [
    "0".repeat(16),
    "g".repeat(16),
    "f".repeat(15),
    "f".repeat(17),
  ])
    expect(() => correlationIds(trace, value)).toThrow(/span ID/);
  expect(() => correlationIds("", id)).toThrow(/requires a trace ID/);
});
it("uses returned matching trace extrema with exact minute padding across services", () => {
  const result = logsForTrace(
    [
      span(),
      span({
        serviceName: " other ",
        startTimeUnixNano: "1700000000000000000",
        endTimeUnixNano: "1700000000000000011",
      }),
      span({ traceId: "f".repeat(32), endTimeUnixNano: "1800000000000000000" }),
    ],
    trace,
    "spans",
  );
  expect(result.selection).toMatchObject({
    kind: "trace",
    traceId: trace,
    startTimeUnixNano: "1699999940000000000",
    endTimeUnixNano: "1700000060000000011",
  });
  expect(result.selection).not.toHaveProperty("serviceName");
  expect(result.selection).not.toHaveProperty("spanId");
  expect(result.selection?.notes.join(" ")).toContain(
    "Trace results were limited",
  );
});
it("preserves exact span service including whitespace, empty and absent service distinctions", () => {
  expect(
    logsForSpan(span({ serviceName: " checkout " })).selection,
  ).toMatchObject({
    traceId: trace,
    spanId: id,
    serviceName: " checkout ",
    startTimeUnixNano: "1699999940000000001",
    endTimeUnixNano: "1700000060000000009",
  });
  const empty = logsForSpan(span({ serviceName: "" })).selection;
  expect(empty?.serviceName).toBe("");
  expect(logsForSpan(span({ serviceName: null })).selection).not.toHaveProperty(
    "serviceName",
  );
});
it("handles zero/invalid intervals and exposes ignored timing rather than inventing a window", () => {
  for (const override of [
    { startTimeUnixNano: "0" },
    { endTimeUnixNano: "0" },
    { startTimeUnixNano: "bad" },
    { startTimeUnixNano: "-1" },
    { startTimeUnixNano: "18446744073709551616" },
    { endTimeUnixNano: "1" },
  ])
    expect(logsForSpan(span(override)).disabledReason).toMatch(/time interval/);
  expect(
    logsForTrace([span({ startTimeUnixNano: "0" })], trace).selection,
  ).toBeUndefined();
  expect(
    logsForTrace(
      [span(), span({ startTimeUnixNano: "0" })],
      trace,
    ).selection?.notes.join(" "),
  ).toContain("1 returned spans");
  expect(
    logsForSpan(span({ endTimeUnixNano: "1700000000000000001" })).selection,
  ).toBeDefined();
});
it("clamps padding explicitly but disables a window that would need to include uint64 MAX", () => {
  const lower = logsForSpan(
    span({ startTimeUnixNano: "1", endTimeUnixNano: "2" }),
  ).selection!;
  expect(lower.startTimeUnixNano).toBe("0");
  expect(lower.notes.join(" ")).toContain("Unix epoch");
  const upper = logsForSpan(
    span({
      startTimeUnixNano: "18446744073709551613",
      endTimeUnixNano: "18446744073709551614",
    }),
  ).selection!;
  expect(upper.endTimeUnixNano).toBe("18446744073709551615");
  expect(upper.notes.join(" ")).toContain("cannot be included");
  expect(
    logsForSpan(span({ endTimeUnixNano: "18446744073709551615" }))
      .disabledReason,
  ).toMatch(/exclusive log-search end/);
  expect(
    logsForTrace([span({ endTimeUnixNano: "18446744073709551615" })], trace)
      .selection,
  ).toBeUndefined();
});
