// @vitest-environment jsdom
import { screen, within, fireEvent } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { bestLogTime } from "./log-time.ts";
import { timestamp } from "./logs.tsx";
import {
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

it("selects event then observed then ingestion without rewriting exact timestamps", () => {
  const original = {
    timeUnixNano: "18446744073709551615",
    observedTimeUnixNano: "1700000000000000009",
    ingestedAtUnixNano: "1700000000000000010",
  };
  expect(bestLogTime(original)).toEqual({
    kind: "known",
    source: "Event",
    unixNano: "18446744073709551615",
  });
  expect(bestLogTime({ ...original, timeUnixNano: "0" })).toEqual({
    kind: "known",
    source: "Observed",
    unixNano: "1700000000000000009",
  });
  expect(
    bestLogTime({ ...original, timeUnixNano: "0", observedTimeUnixNano: "0" }),
  ).toEqual({
    kind: "known",
    source: "Ingested",
    unixNano: "1700000000000000010",
  });
  expect(original.timeUnixNano).toBe("18446744073709551615");
  expect(
    bestLogTime({
      timeUnixNano: "0",
      observedTimeUnixNano: "0",
      ingestedAtUnixNano: "0",
    }),
  ).toEqual({ kind: "unknown" });
});

it("reports malformed or out-of-u64 source data instead of silently inventing a fallback", () => {
  for (const invalid of ["", "-1", "x", "1.5", "18446744073709551616"]) {
    expect(
      bestLogTime({
        timeUnixNano: invalid,
        observedTimeUnixNano: "1",
        ingestedAtUnixNano: "2",
      }),
    ).toEqual({ kind: "invalid", source: "Event", unixNano: invalid });
    expect(
      bestLogTime({
        timeUnixNano: "0",
        observedTimeUnixNano: invalid,
        ingestedAtUnixNano: "2",
      }),
    ).toEqual({ kind: "invalid", source: "Observed", unixNano: invalid });
  }
});

it("shows each best-time source and exact nanoseconds while retaining all raw timestamps including zero", async () => {
  const rows = [
    row("event source"),
    { ...row("observed source"), timeUnixNano: "0" },
    { ...row("ingested source"), timeUnixNano: "0", observedTimeUnixNano: "0" },
    {
      ...row("unknown source"),
      timeUnixNano: "0",
      observedTimeUnixNano: "0",
      ingestedAtUnixNano: "0",
    },
  ];
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search")) return Response.json(logResponse(rows));
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByText("event source");
  expect(
    screen.getByRole("columnheader", { name: "Log time (UTC)" }),
  ).toBeTruthy();
  for (let i = 0; i < rows.length; i++) {
    const record = rows[i]!;
    const tr = screen.getByText(record.bodyText!).closest("tr")!;
    const time = within(tr).getAllByRole("cell")[0]!;
    const best = bestLogTime(record);
    if (best.kind === "known") {
      expect(within(time).getByText(timestamp(best.unixNano))).toBeTruthy();
      expect(within(time).getByText(best.source)).toBeTruthy();
    } else {
      expect(time.textContent).toBe("Unknown time");
    }
    const summary = within(tr).getByText("Record details");
    fireEvent.click(summary);
    const details = summary.closest("details")!;
    expect(within(details).getByText("Event time")).toBeTruthy();
    expect(within(details).getByText("Observed time")).toBeTruthy();
    expect(within(details).getByText("Ingested time")).toBeTruthy();
    for (const value of [
      record.timeUnixNano,
      record.observedTimeUnixNano,
      record.ingestedAtUnixNano,
    ])
      expect(
        within(details).getAllByText(`${timestamp(value)} · ${value} ns`)
          .length,
      ).toBeGreaterThan(0);
  }
  expect(
    screen.getByText(
      /Log time uses event time when available, otherwise observed time/,
    ),
  ).toBeTruthy();
});
