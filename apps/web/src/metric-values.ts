/** Decode the API's unsigned IEEE-754 binary64 bits without parsing rounded JSON numbers. */
export function doubleFromBits(bits: string): number {
  const raw = BigInt(bits);
  if (raw < 0n || raw > 0xffffffffffffffffn)
    throw new Error("Invalid binary64 bits");
  const view = new DataView(new ArrayBuffer(8));
  view.setBigUint64(0, raw, false);
  return view.getFloat64(0, false);
}

export function doubleText(bits: string): string {
  try {
    const value = doubleFromBits(bits);
    return Object.is(value, -0)
      ? "-0"
      : Number.isNaN(value)
        ? "NaN"
        : value === Infinity
          ? "+Infinity"
          : value === -Infinity
            ? "-Infinity"
            : String(value);
  } catch {
    return "Invalid binary64 bits";
  }
}

/** Conservative draw range; exact integers and float bits remain available in the table. */
export function plotValue(
  integer?: string | null,
  bits?: string | null,
): number | null {
  try {
    if (integer != null) {
      const value = BigInt(integer);
      return value >= BigInt(Number.MIN_SAFE_INTEGER) &&
        value <= BigInt(Number.MAX_SAFE_INTEGER)
        ? Number(value)
        : null;
    }
    if (bits != null) {
      const value = doubleFromBits(bits);
      return Number.isFinite(value) &&
        Math.abs(value) <= Number.MAX_SAFE_INTEGER
        ? value
        : null;
    }
    return null;
  } catch {
    return null;
  }
}
