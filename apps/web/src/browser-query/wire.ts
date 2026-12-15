// Parsing and formatting of the o11y wire forms: decimal uint64 strings and hex IDs.
import { invalidArgument } from "./errors.ts";

const U64_MAX = (1n << 64n) - 1n;

/** A decimal uint64 string. */
export function parseUint64(value: string): bigint {
  if (!/^[0-9]{1,20}$/.test(value)) throw invalidArgument();
  const parsed = BigInt(value);
  if (parsed > U64_MAX) throw invalidArgument();
  return parsed;
}

/** Exactly `bytes` bytes of hexadecimal, in either case. */
export function parseHexId(value: string, bytes: number): Uint8Array {
  if (value.length !== bytes * 2 || !/^[0-9a-fA-F]*$/.test(value)) throw invalidArgument();
  return Uint8Array.from({ length: bytes }, (_, i) =>
    Number.parseInt(value.slice(i * 2, i * 2 + 2), 16),
  );
}

/** Lowercase hexadecimal. */
export function hex(bytes: Uint8Array): string {
  let output = "";
  for (const byte of bytes) output += byte.toString(16).padStart(2, "0");
  return output;
}

/** Standard base64 with padding. */
export function base64(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

const encoder = new TextEncoder();
/** Bytes of a value's JSON serialization, as the response budget counts them. */
export function jsonBytes(value: unknown): number {
  return encoder.encode(JSON.stringify(value)).length;
}
