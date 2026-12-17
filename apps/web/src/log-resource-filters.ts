import type { Objects } from "@o11y/api";

import { isResourceColumnName } from "./browser-query/log-scan.ts";

export function validateResourceFilters(
  filters: readonly Objects.O11yLogResourceFilter[],
): void {
  if (filters.length > 16)
    throw new Error("Use at most 16 resource column filters.");
  const names = new Set<string>();
  for (const filter of filters) {
    if (!isResourceColumnName(filter.columnName))
      throw new Error("Choose one of the sink's resource columns.");
    if (
      typeof filter.value !== "string" ||
      new TextEncoder().encode(filter.value).length > 1024
    )
      throw new Error("Each exact resource value must fit 1,024 UTF-8 bytes.");
    if (names.has(filter.columnName))
      throw new Error("Use each resource column only once.");
    names.add(filter.columnName);
  }
}
