import type { Objects } from "@o11y/api";

export function validateResourceFilters(
  filters: readonly Objects.O11yLogResourceFilter[],
): void {
  if (filters.length > 16)
    throw new Error("Use at most 16 resource column filters.");
  const names = new Set<string>();
  for (const filter of filters) {
    if (
      !/^attr_[a-z][a-z0-9_]*$/.test(filter.columnName) ||
      filter.columnName.length > 64
    )
      throw new Error("Choose a valid resource column name starting attr_.");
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
