// @vitest-environment jsdom
import { screen, within, fireEvent } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { bestLogTime } from "./log-time.ts";
import { timestamp } from "./logs.tsx";
import { compactTime } from "./log-table.tsx";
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
    { ...row("observed source", "1"), timeUnixNano: "0" },
    { ...row("ingested source", "2"), timeUnixNano: "0", observedTimeUnixNano: "0" },
    {
      ...row("unknown source", "3"),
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
    screen.getByRole("columnheader", { name: /^Log time \(UTC\)/ }),
  ).toBeTruthy();
  for (let i = 0; i < rows.length; i++) {
    const record = rows[i]!;
    const trigger = screen.getByRole("button", {
      name: new RegExp(`^Inspect log row ${i + 1}:`),
    });
    const tr = trigger.closest("tr")!;
    const time = within(tr).getAllByRole("gridcell")[0]!;
    const best = bestLogTime(record);
    if (best.kind === "known") {
      // Milliseconds in the row; the exact source and nanoseconds on the cell.
      expect(time.textContent).toContain(compactTime(best.unixNano));
      expect(
        within(time).getByTitle(`${best.source} time · ${best.unixNano} ns`),
      ).toBeTruthy();
      if (best.source !== "Event")
        expect(within(time).getByText(best.source.toLowerCase())).toBeTruthy();
    } else {
      expect(time.textContent).toBe("Unknown time");
    }
    fireEvent.click(trigger);
    const details = screen.getByRole("complementary", { name: "Record details" });
    expect(document.activeElement).toBe(
      within(details).getByRole("heading", { name: "Record details" }),
    );
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    // Every raw clock leads with its UTC reading and keeps its exact nanoseconds; zero is unset.
    const fields = within(details).getByRole("list", { name: "Log record fields" });
    for (const [key, value] of [
      ["timeUnixNano", record.timeUnixNano],
      ["observedTimeUnixNano", record.observedTimeUnixNano],
      ["ingestedAtUnixNano", record.ingestedAtUnixNano],
    ] as const) {
      const text = within(fields).getByText(key).closest("li")!.textContent!;
      expect(text).toContain(value);
      expect(text).toContain(/^0+$/.test(value) ? "—" : timestamp(value));
      expect(text).not.toContain("app ingestion");
    }
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(screen.queryByRole("complementary", { name: "Record details" })).toBeNull();
    expect(document.activeElement).toBe(trigger);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  }
  fireEvent.click(screen.getByText("Snapshot details"));
  const request = f.request.mock.calls.find(([input]) =>
    String(input).endsWith("/logs/search"),
  )!;
  const { startTimeUnixNano, endTimeUnixNano } = JSON.parse(String(request[1]?.body));
  expect(screen.getByText(timestamp(startTimeUnixNano))).toBeTruthy();
  expect(screen.getByText(timestamp(endTimeUnixNano))).toBeTruthy();
  expect(
    screen.getByText(
      /Log time uses event time when available, otherwise observed time/,
    ),
  ).toBeTruthy();
});

it("selects duplicate rows separately without a request and retires the inspector on editing", async () => {
  const duplicate = row("duplicate message");
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search")) {
      return Response.json(logResponse([duplicate, { ...duplicate, rowId: "1" }]));
    }
    return platformResponse(input);
  });
  show(f.runtime);
  const second = await screen.findByRole("button", { name: /^Inspect log row 2:/ });
  fireEvent.click(second);
  const details = screen.getByRole("complementary", { name: "Record details" });
  expect(within(details).getByText("Row 2 of 2 returned")).toBeTruthy();
  expect(screen.getByText("2 rows returned")).toBeTruthy();
  expect(
    f.request.mock.calls.filter(([input]) => String(input).endsWith("/logs/search")),
  ).toHaveLength(1);

  fireEvent.change(screen.getByLabelText("Body contains"), {
    target: { value: "duplicate" },
  });
  expect(screen.queryByRole("complementary", { name: "Record details" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await screen.findByRole("button", { name: /^Inspect log row 2:/ });
  expect(screen.queryByRole("complementary", { name: "Record details" })).toBeNull();
});
