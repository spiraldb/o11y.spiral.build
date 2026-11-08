/** Validate an add-only form; the backend remains authoritative for schema and revision checks. */
export function validateResourceColumn(
  columnName: string,
  attributeKey: string,
  existing: ReadonlyMap<string, string>,
): void {
  if (
    !/^attr_[a-z][a-z0-9_]*$/.test(columnName) ||
    new TextEncoder().encode(columnName).length > 64
  )
    throw new Error(
      "Use a column name starting attr_ followed by a lowercase letter, then lowercase letters, digits or underscores, up to 64 bytes.",
    );
  if (
    attributeKey === "" ||
    new TextEncoder().encode(attributeKey).length > 1024
  )
    throw new Error(
      "Enter an exact resource attribute key from 1 to 1,024 UTF-8 bytes.",
    );
  if (existing.has(columnName))
    throw new Error(
      "This column name is already configured. Choose a new name.",
    );
  if ([...existing.values()].includes(attributeKey))
    throw new Error("This resource attribute key already has a column.");
  if (existing.size >= 16)
    throw new Error(
      "This sink already has the maximum of 16 resource string columns.",
    );
}
