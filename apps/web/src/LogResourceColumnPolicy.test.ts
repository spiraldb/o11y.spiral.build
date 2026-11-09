import { expect, it } from "vitest";
import { validateResourceColumn } from "./log-resource-column-policy.ts";

it("accepts exact resource keys including whitespace and validates column names without trimming", () => {
  expect(() =>
    validateResourceColumn("attr_team_1", " team ", new Map()),
  ).not.toThrow();
  expect(() =>
    validateResourceColumn(
      "attr_a" + "b".repeat(58),
      "é".repeat(512),
      new Map(),
    ),
  ).not.toThrow();
  for (const name of [
    "attr_",
    "attr_1team",
    "Attr_team",
    "attr_Team",
    "attr_team-1",
    " attr_team",
    "attr_é",
    "attr_a" + "b".repeat(59),
  ])
    expect(() => validateResourceColumn(name, "team", new Map())).toThrow(
      /column name/,
    );
  for (const key of ["", "é".repeat(513)])
    expect(() => validateResourceColumn("attr_team", key, new Map())).toThrow(
      /attribute key/,
    );
});

it("prevents duplicate names/keys and adding a seventeenth mapping", () => {
  const existing = new Map([["attr_team", "team"]]);
  expect(() => validateResourceColumn("attr_team", "other", existing)).toThrow(
    /already configured/,
  );
  expect(() => validateResourceColumn("attr_other", "team", existing)).toThrow(
    /already has a column/,
  );
  const full = new Map(
    Array.from({ length: 16 }, (_, i) => [`attr_team${i}`, `team${i}`]),
  );
  expect(() => validateResourceColumn("attr_other", "other", full)).toThrow(
    /maximum of 16/,
  );
});
