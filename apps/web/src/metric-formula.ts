import type { Objects } from "@o11y/api";
import { groupKey } from "./metrics-explorer-model.ts";

/** An arithmetic expression over query letters, such as `(a - b) / a * 100`. */
export type FormulaExpr =
  | { kind: "number"; value: number }
  | { kind: "ref"; id: string }
  | { kind: "negate"; operand: FormulaExpr }
  | { kind: "binary"; op: "+" | "-" | "*" | "/"; left: FormulaExpr; right: FormulaExpr };

export type ParsedFormula =
  | { ok: true; expr: FormulaExpr; refs: string[] }
  | { ok: false; error: string };

type Token =
  | { kind: "number"; value: number; at: number }
  | { kind: "ref"; id: string; at: number }
  | { kind: "op"; op: "+" | "-" | "*" | "/" | "(" | ")"; at: number };

const OPERATORS: Record<string, "+" | "-" | "*" | "/" | "(" | ")"> = {
  "+": "+",
  "-": "-",
  "−": "-",
  "*": "*",
  "×": "*",
  "/": "/",
  "÷": "/",
  "(": "(",
  ")": ")",
};

function tokenize(text: string): Token[] | string {
  const tokens: Token[] = [];
  let at = 0;
  while (at < text.length) {
    const char = text[at];
    if (/\s/.test(char)) {
      at++;
      continue;
    }
    const number = /^(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?/.exec(text.slice(at));
    if (number) {
      tokens.push({ kind: "number", value: Number(number[0]), at });
      at += number[0].length;
      continue;
    }
    const name = /^[A-Za-z_]\w*/.exec(text.slice(at));
    if (name) {
      tokens.push({ kind: "ref", id: name[0].toLowerCase(), at });
      at += name[0].length;
      continue;
    }
    const op = OPERATORS[char];
    if (!op) return `Unexpected “${char}” at position ${at + 1}`;
    tokens.push({ kind: "op", op, at });
    at++;
  }
  return tokens;
}

/** Parses `+ − × ÷`, their ASCII forms, numbers, query letters and parentheses. */
export function parseFormula(text: string): ParsedFormula {
  const tokens = tokenize(text);
  if (typeof tokens === "string") return { ok: false, error: tokens };
  if (tokens.length === 0) return { ok: false, error: "Enter a formula, such as a / b" };
  let index = 0;
  const peek = () => tokens[index];
  const isOp = (token: Token | undefined, ...ops: string[]): token is Token & { kind: "op" } =>
    token?.kind === "op" && ops.includes(token.op);
  const where = () => {
    const token = peek();
    return token ? `at position ${token.at + 1}` : "at the end";
  };

  function primary(): FormulaExpr {
    const token = peek();
    if (!token) throw new Error("Expected a value at the end");
    if (token.kind === "number") {
      index++;
      return { kind: "number", value: token.value };
    }
    if (token.kind === "ref") {
      index++;
      return { kind: "ref", id: token.id };
    }
    if (token.op === "(") {
      index++;
      const inner = sum();
      if (!isOp(peek(), ")")) throw new Error(`Expected “)” ${where()}`);
      index++;
      return inner;
    }
    throw new Error(`Expected a value ${where()}`);
  }
  function unary(): FormulaExpr {
    if (isOp(peek(), "-", "+")) {
      const sign = (peek() as Token & { kind: "op" }).op;
      index++;
      const operand = unary();
      return sign === "-" ? { kind: "negate", operand } : operand;
    }
    return primary();
  }
  function product(): FormulaExpr {
    let left = unary();
    while (isOp(peek(), "*", "/")) {
      const op = (peek() as Token & { kind: "op" }).op as "*" | "/";
      index++;
      left = { kind: "binary", op, left, right: unary() };
    }
    return left;
  }
  function sum(): FormulaExpr {
    let left = product();
    while (isOp(peek(), "+", "-")) {
      const op = (peek() as Token & { kind: "op" }).op as "+" | "-";
      index++;
      left = { kind: "binary", op, left, right: product() };
    }
    return left;
  }

  try {
    const expr = sum();
    if (index < tokens.length) throw new Error(`Unexpected “${text.slice(tokens[index].at).trim()[0]}” ${where()}`);
    return { ok: true, expr, refs: [...new Set(references(expr))] };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
}

function references(expr: FormulaExpr): string[] {
  switch (expr.kind) {
    case "number":
      return [];
    case "ref":
      return [expr.id];
    case "negate":
      return references(expr.operand);
    case "binary":
      return [...references(expr.left), ...references(expr.right)];
  }
}

/** The formula's value for one bucket; a missing operand or a division by zero is a gap. */
export function evaluate(expr: FormulaExpr, value: (id: string) => number | null): number | null {
  switch (expr.kind) {
    case "number":
      return expr.value;
    case "ref":
      return value(expr.id);
    case "negate": {
      const operand = evaluate(expr.operand, value);
      return operand === null ? null : -operand;
    }
    case "binary": {
      const left = evaluate(expr.left, value);
      const right = evaluate(expr.right, value);
      if (left === null || right === null) return null;
      const result =
        expr.op === "+"
          ? left + right
          : expr.op === "-"
            ? left - right
            : expr.op === "*"
              ? left * right
              : right === 0
                ? null
                : left / right;
      return result !== null && Number.isFinite(result) ? result : null;
    }
  }
}

/**
 * Whether the result is in its queries' unit: sums and differences of queries, and queries scaled
 * by constants, keep it; products and ratios of queries do not.
 */
export function formulaUnit(expr: FormulaExpr): "unit" | "number" | "mixed" {
  switch (expr.kind) {
    case "number":
      return "number";
    case "ref":
      return "unit";
    case "negate":
      return formulaUnit(expr.operand);
    case "binary": {
      const left = formulaUnit(expr.left);
      const right = formulaUnit(expr.right);
      if (left === "mixed" || right === "mixed") return "mixed";
      if (expr.op === "+" || expr.op === "-")
        return left === "unit" || right === "unit" ? "unit" : "number";
      if (expr.op === "*")
        return left === "unit" && right === "unit" ? "mixed" : left === "unit" || right === "unit" ? "unit" : "number";
      return right === "unit" ? "mixed" : left;
    }
  }
}

export interface FormulaSource {
  /** The source's lines, all over the same buckets. */
  lines: readonly { group: Objects.O11yMetricTag[]; values: readonly (number | null)[] }[];
  /** The tag ids the query groups by; empty for one line over all series. */
  groupBy: readonly string[];
}

export interface FormulaLine {
  group: Objects.O11yMetricTag[];
  values: (number | null)[];
}

/**
 * Evaluates a formula per bucket. Lines of grouped queries join on identical group tag values,
 * keeping only groups every grouped query has; a query without group-by broadcasts its one line.
 */
export function evaluateFormula(
  expr: FormulaExpr,
  refs: readonly string[],
  sources: ReadonlyMap<string, FormulaSource>,
  bucketCount: number,
): { lines: FormulaLine[] } | { error: string } {
  const grouped = refs.filter((id) => sources.get(id)!.groupBy.length > 0);
  const tagSets = new Set(grouped.map((id) => [...sources.get(id)!.groupBy].sort().join("&")));
  if (tagSets.size > 1)
    return {
      error: `Queries ${grouped.join(", ")} group by different tags; group them by the same tags to combine them.`,
    };
  const byGroup = new Map<string, Map<string, readonly (number | null)[]>>();
  for (const id of refs)
    byGroup.set(id, new Map(sources.get(id)!.lines.map((line) => [groupKey(line.group), line.values])));
  const broadcast = new Map<string, readonly (number | null)[] | undefined>();
  for (const id of refs)
    if (!grouped.includes(id)) broadcast.set(id, sources.get(id)!.lines[0]?.values);
  if ([...broadcast.values()].some((values) => values === undefined)) return { lines: [] };

  const groups: Objects.O11yMetricTag[][] = grouped.length
    ? sources
        .get(grouped[0])!
        .lines.map((line) => line.group)
        .filter((group) => grouped.every((id) => byGroup.get(id)!.has(groupKey(group))))
    : [[]];
  return {
    lines: groups.map((group) => {
      const key = groupKey(group);
      const operand = (id: string) => broadcast.get(id) ?? byGroup.get(id)!.get(key)!;
      return {
        group,
        values: Array.from({ length: bucketCount }, (_, bucket) =>
          evaluate(expr, (id) => operand(id)[bucket] ?? null),
        ),
      };
    }),
  };
}
