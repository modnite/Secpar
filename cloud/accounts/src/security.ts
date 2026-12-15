// Optional two-step sign-in: an authenticator app code (TOTP, RFC 6238: SHA-1, six digits, 30 seconds)
// or one of ten one-use backup codes. Also "Sign out everywhere", which raises the account's trust
// epoch so its computers forget the devices that were paired through the account.

import { historyForAll } from "./linked";

export interface SecurityEnv {
  DB: D1Database;
  GRANT_PRIVATE_JWK: string;
}
interface Helpers {
  body(request: Request): Promise<Record<string, unknown>>;
  fail(status: number, code: string): never;
  limit(request: Request, env: unknown, operation: string, maximum: number): Promise<void>;
}
type Me = { id: string; handle: string };

const now = () => Math.floor(Date.now() / 1000);
const q = (env: SecurityEnv, sql: string, ...args: (string | number)[]) => env.DB.prepare(sql).bind(...args);
const json = (data: unknown, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-content-type-options": "nosniff" } });
const STEP = 30;
const BACKUP_CODES = 10;
// No 0/o, 1/l/i: a code is read off paper and typed back.
const BACKUP_ALPHABET = "abcdefghjkmnpqrstuvwxyz23456789";
const B32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

export function base32(bytes: Uint8Array): string {
  let bits = 0, value = 0, out = "";
  for (const b of bytes) {
    value = (value << 8) | b;
    bits += 8;
    while (bits >= 5) {
      out += B32[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
  }
  if (bits > 0) out += B32[(value << (5 - bits)) & 31];
  return out;
}

/** The six digit code for one 30 second step. */
export async function totp(secret: Uint8Array<ArrayBuffer>, step: number): Promise<string> {
  const counter = new Uint8Array(8);
  new DataView(counter.buffer).setBigUint64(0, BigInt(step));
  const key = await crypto.subtle.importKey("raw", secret, { name: "HMAC", hash: "SHA-1" }, false, ["sign"]);
  const h = new Uint8Array(await crypto.subtle.sign("HMAC", key, counter));
  const o = h[h.length - 1] & 15;
  const n = (((h[o] & 0x7f) << 24) | (h[o + 1] << 16) | (h[o + 2] << 8) | h[o + 3]) % 1_000_000;
  return String(n).padStart(6, "0");
}

function same(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

async function digest(s: string): Promise<string> {
  return Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s))), (b) => b.toString(16).padStart(2, "0")).join("");
}

// The authenticator secret is encrypted at rest with a key derived from the service's signing key,
// bound to the account, so a copy of the database alone does not give anyone the codes.
async function sealKey(env: SecurityEnv): Promise<CryptoKey> {
  const jwk = JSON.parse(env.GRANT_PRIVATE_JWK);
  if (typeof jwk.d !== "string" || !/^[\w-]{43}$/.test(jwk.d)) throw new Error("Invalid signing configuration");
  const material = await crypto.subtle.importKey("raw", Buffer.from(jwk.d, "base64url"), "HKDF", false, ["deriveKey"]);
  return crypto.subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt: new TextEncoder().encode("secpar-accounts"), info: new TextEncoder().encode("two-step-secret-v1") },
    material, { name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"],
  );
}
async function seal(env: SecurityEnv, user: string, secret: Uint8Array<ArrayBuffer>): Promise<string> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const box = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: new TextEncoder().encode(user) }, await sealKey(env), secret);
  return `${Buffer.from(iv).toString("base64url")}.${Buffer.from(box).toString("base64url")}`;
}
async function unseal(env: SecurityEnv, user: string, sealed: string): Promise<Uint8Array<ArrayBuffer>> {
  const [iv, box] = sealed.split(".");
  return new Uint8Array(await crypto.subtle.decrypt({ name: "AES-GCM", iv: Buffer.from(iv, "base64url"), additionalData: new TextEncoder().encode(user) }, await sealKey(env), Buffer.from(box, "base64url")));
}

type Row = { secret: string; enabled: number; last_step: number };
const row = (env: SecurityEnv, user: string) => q(env, "SELECT secret,enabled,last_step FROM two_step WHERE user_id=?", user).first<Row>();

export async function twoStepOn(env: SecurityEnv, user: string): Promise<boolean> {
  return !!(await q(env, "SELECT 1 FROM two_step WHERE user_id=? AND enabled=1", user).first());
}

/** An authenticator code one step either side of now, each step usable once. */
async function authenticatorMatches(env: SecurityEnv, user: string, r: Row, code: string): Promise<boolean> {
  const secret = await unseal(env, user, r.secret);
  const current = Math.floor(Date.now() / 1000 / STEP);
  for (const step of [current - 1, current, current + 1]) {
    if (step <= r.last_step || !same(await totp(secret, step), code)) continue;
    const used = await q(env, "UPDATE two_step SET last_step=? WHERE user_id=? AND last_step<?", step, user, step).run();
    return used.meta.changes > 0;
  }
  return false;
}

/** Typed backup codes ignore spaces, dashes and letter case. */
export function backupForm(code: string): string | null {
  const plain = code.replaceAll(/[\s-]/g, "").toLowerCase();
  return /^[a-z0-9]{10}$/.test(plain) ? plain : null;
}

/** Checks a second step for an account that has it on: an authenticator code or a backup code, which is used up. */
export async function secondStepMatches(env: SecurityEnv, user: string, code: unknown): Promise<boolean> {
  if (typeof code !== "string" || code.length > 40) return false;
  const r = await row(env, user);
  if (!r?.enabled) return false;
  const digits = code.replaceAll(/\s/g, "");
  if (/^[0-9]{6}$/.test(digits)) return authenticatorMatches(env, user, r, digits);
  const backup = backupForm(code);
  if (!backup) return false;
  return !!(await q(env, "DELETE FROM backup_codes WHERE hash=? AND user_id=? RETURNING hash", await digest(`${user}:${backup}`), user).first());
}

function newBackupCode(): string {
  const limit = 256 - (256 % BACKUP_ALPHABET.length);
  let out = "";
  while (out.length < 10) {
    for (const b of crypto.getRandomValues(new Uint8Array(16))) {
      if (b < limit && out.length < 10) out += BACKUP_ALPHABET[b % BACKUP_ALPHABET.length];
    }
  }
  return `${out.slice(0, 5)}-${out.slice(5)}`;
}

async function freshBackupCodes(env: SecurityEnv, user: string): Promise<string[]> {
  const codes = Array.from({ length: BACKUP_CODES }, newBackupCode);
  await env.DB.batch([
    q(env, "DELETE FROM backup_codes WHERE user_id=?", user),
    ...(await Promise.all(codes.map(async (c) => q(env, "INSERT INTO backup_codes(hash,user_id) VALUES(?,?)", await digest(`${user}:${backupForm(c)}`), user)))),
  ]);
  return codes;
}

export async function securityRoutes(request: Request, env: SecurityEnv, me: Me, api: Helpers): Promise<Response | null> {
  const path = new URL(request.url).pathname, method = request.method;
  if (path === "/v1/me/security" && method === "GET") {
    const on = await twoStepOn(env, me.id);
    const left = on ? (await q(env, "SELECT COUNT(*) AS n FROM backup_codes WHERE user_id=?", me.id).first<{ n: number }>())?.n ?? 0 : 0;
    return json({ two_step: on, backup_codes: left });
  }
  if (path === "/v1/me/sign-out-everywhere" && method === "POST") {
    await env.DB.batch([
      q(env, "UPDATE accounts SET trust_epoch=trust_epoch+1 WHERE id=?", me.id),
      q(env, "DELETE FROM sign_in_tickets WHERE user_id=?", me.id),
      q(env, "DELETE FROM owner_pairings WHERE owner=?", me.id),
      historyForAll(env, "?", me.id),
      q(env, "DELETE FROM sessions WHERE user_id=?", me.id),
    ]);
    return json({ signed_out: true });
  }
  if (!path.startsWith("/v1/me/two-step/") || method !== "POST") return null;
  await api.limit(request, env, "two_step", 10);
  const action = path.slice("/v1/me/two-step/".length);
  if (action === "setup") {
    if (await twoStepOn(env, me.id)) api.fail(409, "two_step_already_on");
    const secret = crypto.getRandomValues(new Uint8Array(20));
    await q(env, "INSERT INTO two_step(user_id,secret,enabled,last_step,created) VALUES(?,?,0,0,?) ON CONFLICT(user_id) DO UPDATE SET secret=excluded.secret,enabled=0,last_step=0,created=excluded.created", me.id, await seal(env, me.id, secret), now()).run();
    const key = base32(secret);
    const label = encodeURIComponent(`Secpar:${me.handle}`);
    return json({ secret: key, uri: `otpauth://totp/${label}?secret=${key}&issuer=Secpar&algorithm=SHA1&digits=6&period=${STEP}` });
  }
  const code = (await api.body(request)).code;
  if (action === "enable") {
    const r = await row(env, me.id);
    if (!r) api.fail(409, "two_step_not_set_up");
    if (r.enabled) api.fail(409, "two_step_already_on");
    const digits = typeof code === "string" ? code.replaceAll(/\s/g, "") : "";
    if (!/^[0-9]{6}$/.test(digits) || !(await authenticatorMatches(env, me.id, r, digits))) api.fail(400, "wrong_code");
    await q(env, "UPDATE two_step SET enabled=1 WHERE user_id=?", me.id).run();
    return json({ two_step: true, backup_codes: await freshBackupCodes(env, me.id) });
  }
  if (action === "disable" || action === "backup-codes") {
    if (!(await twoStepOn(env, me.id))) api.fail(409, "two_step_off");
    if (!(await secondStepMatches(env, me.id, code))) api.fail(400, "wrong_code");
    if (action === "backup-codes") return json({ two_step: true, backup_codes: await freshBackupCodes(env, me.id) });
    await env.DB.batch([
      q(env, "DELETE FROM backup_codes WHERE user_id=?", me.id),
      q(env, "DELETE FROM two_step WHERE user_id=?", me.id),
    ]);
    return json({ two_step: false });
  }
  return null;
}
