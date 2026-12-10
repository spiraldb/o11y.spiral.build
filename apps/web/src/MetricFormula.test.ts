import { describe, expect, it } from "vitest";
import type { Objects } from "@o11y/api";
import {
  evaluate,
  evaluateFormula,
  formulaUnit,
  parseFormula,
  type FormulaSource,
} from "./metric-formula.ts";

function value(text: string, values: Record<string, number | null> = {}) {
  const parsed = parseFormula(text);
  if (!parsed.ok) throw new Error(parsed.error);
  return evaluate(parsed.expr, (id) => values[id] ?? null);
}

const route = (path: string): Objects.O11yMetricTag[] => [
  { source: "point", key: "http.route", value: path },
];

describe("formula parser", () => {
  it("follows precedence, associativity, unary minus and parentheses", () => {
    expect(value("1 + 2 * 3")).toBe(7);
    expect(value("(1 + 2) * 3")).toBe(9);
    expect(value("8 / 4 / 2")).toBe(1);
    expect(value("10 - 4 - 3")).toBe(3);
    expect(value("-2 * -(3 - 5)")).toBe(-4);
    expect(value("1.5e2 + .5")).toBe(150.5);
    expect(value("a × 2 − b ÷ 4", { a: 3, b: 8 })).toBe(4);
  });

  it("lists each query once and rejects malformed input", () => {
    expect(parseFormula("a / (a + b)")).toMatchObject({ ok: true, refs: ["a", "b"] });
    expect(parseFormula("")).toMatchObject({ ok: false });
    expect(parseFormula("a +")).toEqual({ ok: false, error: "Expected a value at the end" });
    expect(parseFormula("(a + b")).toEqual({ ok: false, error: "Expected “)” at the end" });
    expect(parseFormula("a b")).toMatchObject({ ok: false, error: "Unexpected “b” at position 3" });
    expect(parseFormula("a % b")).toEqual({ ok: false, error: "Unexpected “%” at position 3" });
  });

  it("turns missing operands and division by zero into gaps", () => {
    expect(value("a + 1", { a: null })).toBeNull();
    expect(value("a / b", { a: 1, b: 0 })).toBeNull();
    expect(value("0 / 0")).toBeNull();
  });

  it("keeps the queries' unit only for sums and constant scaling", () => {
    const unit = (text: string) => {
      const parsed = parseFormula(text);
      if (!parsed.ok) throw new Error(parsed.error);
      return formulaUnit(parsed.expr);
    };
    expect(unit("a + b")).toBe("unit");
    expect(unit("(a - b) * 2")).toBe("unit");
    expect(unit("a / 1000")).toBe("unit");
    expect(unit("a / b")).toBe("mixed");
    expect(unit("a * b")).toBe("mixed");
    expect(unit("100 / a")).toBe("mixed");
    expect(unit("2 * 3")).toBe("number");
  });
});

describe("formula evaluation", () => {
  const errors: FormulaSource = {
    groupBy: ["p:http.route"],
    lines: [
      { group: route("/a"), values: [1, 2, null] },
      { group: route("/b"), values: [4, 0, 6] },
      { group: route("/c"), values: [1, 1, 1] },
    ],
  };
  const requests: FormulaSource = {
    groupBy: ["p:http.route"],
    lines: [
      { group: route("/b"), values: [8, 8, 8] },
      { group: route("/a"), values: [10, 10, 10] },
    ],
  };
  const total: FormulaSource = { groupBy: [], lines: [{ group: [], values: [100, 200, 0] }] };

  function run(text: string, sources: Record<string, FormulaSource>) {
    const parsed = parseFormula(text);
    if (!parsed.ok) throw new Error(parsed.error);
    return evaluateFormula(parsed.expr, parsed.refs, new Map(Object.entries(sources)), 3);
  }

  it("joins grouped queries on identical group values, keeping shared groups", () => {
    expect(run("a / b", { a: errors, b: requests })).toEqual({
      lines: [
        { group: route("/a"), values: [0.1, 0.2, null] },
        { group: route("/b"), values: [0.5, 0, 0.75] },
      ],
    });
  });

  it("broadcasts a query without group-by against grouped lines", () => {
    expect(run("b / a * 100", { a: total, b: requests })).toEqual({
      lines: [
        { group: route("/b"), values: [8, 4, null] },
        { group: route("/a"), values: [10, 5, null] },
      ],
    });
    expect(run("a * 2", { a: total })).toEqual({ lines: [{ group: [], values: [200, 400, 0] }] });
  });

  it("refuses queries grouped by different tags", () => {
    const byService: FormulaSource = { ...requests, groupBy: ["r:service.name"] };
    expect(run("a + b", { a: errors, b: byService })).toEqual({
      error: "Queries a, b group by different tags; group them by the same tags to combine them.",
    });
  });
});
