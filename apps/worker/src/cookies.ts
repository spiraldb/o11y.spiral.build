import { EncryptJWT, jwtDecrypt } from "jose";

/**
 * Sealed cookies: an encrypted JWT (`dir`, A256GCM) whose audience binds it to one deployment, so
 * a cookie sealed for another origin, client or issuer never opens. A value too long for one
 * cookie is split across numbered ones, read back in order.
 */
export class CookieJar {
  private constructor(
    private readonly key: Uint8Array,
    private readonly binding: string,
  ) {}

  /** `secret` is the standard base64 of at least 32 random bytes; it is hashed to the AES key. */
  static async create(secret: string, binding: string): Promise<CookieJar> {
    let bytes: Uint8Array;
    try {
      bytes = Uint8Array.from(atob(secret.trim()), (c) => c.charCodeAt(0));
    } catch {
      throw new Error("SESSION_KEY must be standard base64.");
    }
    if (bytes.length < 32) throw new Error("SESSION_KEY must hold at least 32 random bytes.");
    const key = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
    return new CookieJar(key, binding);
  }

  /** The `Set-Cookie` values that store `value` under `name` until `expiresAt` (seconds). */
  async seal(name: string, value: unknown, expiresAt: number, request: Request): Promise<string[]> {
    const sealed = await new EncryptJWT({ v: value })
      .setProtectedHeader({ alg: "dir", enc: "A256GCM" })
      .setAudience(this.binding)
      .setIssuedAt()
      .setExpirationTime(expiresAt)
      .encrypt(this.key);
    const maxAge = Math.max(0, expiresAt - now());
    const chunks = sealed.match(/.{1,3800}/g) ?? [];
    if (chunks.length > CHUNKS) throw new Error("A sealed cookie is too large to store.");
    const cookies = chunks.map((chunk, index) => serialize(chunkName(name, index), chunk, maxAge));
    // Clear chunks a longer earlier value left behind.
    for (let index = chunks.length; index < CHUNKS; index++) {
      if (read(request, chunkName(name, index)) !== undefined) cookies.push(clear(chunkName(name, index)));
    }
    return cookies;
  }

  /** The value sealed under `name`, or undefined when it is missing, expired or not this deployment's. */
  async open<T>(request: Request, name: string): Promise<T | undefined> {
    let sealed = "";
    for (let index = 0; index < CHUNKS; index++) {
      const chunk = read(request, chunkName(name, index));
      if (chunk === undefined) break;
      sealed += chunk;
    }
    if (!sealed) return undefined;
    try {
      const { payload } = await jwtDecrypt(sealed, this.key, { audience: this.binding });
      return payload.v as T;
    } catch {
      return undefined;
    }
  }

  /** The `Set-Cookie` values that remove `name` and every chunk of it the request carries. */
  clear(request: Request, name: string): string[] {
    const cookies = [clear(chunkName(name, 0))];
    for (let index = 1; index < CHUNKS; index++) {
      if (read(request, chunkName(name, index)) !== undefined) cookies.push(clear(chunkName(name, index)));
    }
    return cookies;
  }

  /** Whether the request carries anything under `name`, sealed for this deployment or not. */
  static has(request: Request, name: string): boolean {
    return read(request, chunkName(name, 0)) !== undefined;
  }
}

/** At most this many cookies hold one value: about 15 KB, well within a browser's per-site limit. */
const CHUNKS = 4;

function chunkName(name: string, index: number): string {
  return index === 0 ? name : `${name}.${index}`;
}

export function now(): number {
  return Math.floor(Date.now() / 1000);
}

function serialize(name: string, value: string, maxAge: number): string {
  return `${name}=${value}; Path=/; Max-Age=${maxAge}; HttpOnly; Secure; SameSite=Lax`;
}

function clear(name: string): string {
  return `${name}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax`;
}

function read(request: Request, name: string): string | undefined {
  const header = request.headers.get("cookie");
  if (!header) return undefined;
  for (const part of header.split(";")) {
    const index = part.indexOf("=");
    if (index < 0) continue;
    if (part.slice(0, index).trim() === name) return part.slice(index + 1).trim();
  }
  return undefined;
}
