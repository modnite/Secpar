// Profile photos. The apps square and shrink a picture before sending it, so the service only
// checks that the bytes are one small PNG, JPEG or WebP image and keeps them as sent. Each photo
// has a version (a short hash of its bytes); lists carry it as `avatar`, and the apps fetch
// /v1/avatars/<username>/<version>, which never changes and can be cached for good.

export interface AvatarEnv { DB: D1Database }
interface Helpers {
  fail(status: number, code: string): never;
  hash(value: string): Promise<string>;
  limit(request: Request, env: unknown, operation: string, maximum: number): Promise<void>;
}
type Me = { id: string };

/** Largest photo the service keeps, in bytes, and its largest side in pixels. */
export const MAX_BYTES = 256 * 1024;
export const MAX_SIDE = 1024;
const MIN_SIDE = 16;

const now = () => Math.floor(Date.now() / 1000);
const q = (env: AvatarEnv, sql: string, ...args: (string | number | null)[]) => env.DB.prepare(sql).bind(...args);
const json = (data: unknown, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-content-type-options": "nosniff" } });

/** The image type and size of a PNG, JPEG or WebP file, or null for anything else. */
export function sniff(b: Uint8Array): { type: string; width: number; height: number } | null {
  const be16 = (i: number) => (b[i] << 8) | b[i + 1];
  const be32 = (i: number) => ((b[i] << 24) >>> 0) + (b[i + 1] << 16) + (b[i + 2] << 8) + b[i + 3];
  const le16 = (i: number) => b[i] | (b[i + 1] << 8);
  const le24 = (i: number) => b[i] | (b[i + 1] << 8) | (b[i + 2] << 16);
  const ascii = (i: number, s: string) => s.split("").every((c, k) => b[i + k] === c.charCodeAt(0));
  if (b.length >= 33 && b[0] === 0x89 && ascii(1, "PNG\r\n\x1a\n") && ascii(12, "IHDR"))
    return { type: "image/png", width: be32(16), height: be32(20) };
  if (b.length >= 4 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) {
    // Walk the segments to the frame header, which holds the size.
    let i = 2;
    while (i + 9 < b.length) {
      if (b[i] !== 0xff) return null;
      const marker = b[i + 1];
      if (marker === 0xff) { i++; continue; }
      if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) { i += 2; continue; }
      if (marker === 0xd9 || marker === 0xda) return null;
      const length = be16(i + 2);
      if (length < 2) return null;
      if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker))
        return { type: "image/jpeg", width: be16(i + 7), height: be16(i + 5) };
      i += 2 + length;
    }
    return null;
  }
  if (b.length >= 30 && ascii(0, "RIFF") && ascii(8, "WEBP")) {
    if (ascii(12, "VP8 ") && b[23] === 0x9d && b[24] === 0x01 && b[25] === 0x2a)
      return { type: "image/webp", width: le16(26) & 0x3fff, height: le16(28) & 0x3fff };
    if (ascii(12, "VP8L") && b[20] === 0x2f) {
      const bits = b[21] | (b[22] << 8) | (b[23] << 16) | (b[24] << 24);
      return { type: "image/webp", width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
    }
    if (ascii(12, "VP8X")) return { type: "image/webp", width: le24(24) + 1, height: le24(27) + 1 };
  }
  return null;
}

async function raw(request: Request, max: number, fail: Helpers["fail"]): Promise<Uint8Array<ArrayBuffer>> {
  if (Number(request.headers.get("content-length") ?? 0) > max) fail(413, "request_too_large");
  const reader = request.body?.getReader();
  if (!reader) fail(400, "body_required");
  const chunks: Uint8Array[] = [];
  let total = 0;
  while (true) {
    const next = await reader.read();
    if (next.done) break;
    total += next.value.length;
    if (total > max) { await reader.cancel(); fail(413, "request_too_large"); }
    chunks.push(next.value);
  }
  const data = new Uint8Array(total);
  let at = 0;
  for (const c of chunks) { data.set(c, at); at += c.length; }
  return data;
}

function base64(bytes: Uint8Array): string {
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}
function unbase64(text: string): Uint8Array<ArrayBuffer> {
  const s = atob(text);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}
async function version(bytes: Uint8Array<ArrayBuffer>): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest.subarray(0, 6), (x) => x.toString(16).padStart(2, "0")).join("");
}

/** Whether `me` may see `other`'s photo: themselves, anyone they have a friend row or a connection
 * request with, or anyone who appears in search. Never across a block. */
async function mayView(env: AvatarEnv, me: string, other: string, visible: number): Promise<boolean> {
  if (me === other) return true;
  if (await q(env, "SELECT 1 FROM blocks WHERE (owner=? AND blocked=?) OR (owner=? AND blocked=?)", me, other, other, me).first()) return false;
  if (visible) return true;
  const [a, b] = me < other ? [me, other] : [other, me];
  return !!(await q(env, "SELECT 1 FROM friends WHERE a=? AND b=?", a, b).first()) ||
    !!(await q(env, "SELECT 1 FROM connection_requests WHERE (owner=? AND guest=?) OR (owner=? AND guest=?) LIMIT 1", me, other, other, me).first());
}

export async function avatarRoutes(request: Request, env: AvatarEnv, me: Me, h: Helpers): Promise<Response | null> {
  const url = new URL(request.url);
  const path = url.pathname;
  const method = request.method;
  if (path === "/v1/me/avatar" && method === "PUT") {
    await h.limit(request, env, "avatar", 10);
    const bytes = await raw(request, MAX_BYTES, h.fail);
    const image = sniff(bytes);
    if (!image) h.fail(415, "unsupported_image");
    const declared = (request.headers.get("content-type") ?? "").split(";")[0].trim().toLowerCase();
    if (declared && declared !== "application/octet-stream" && declared !== image.type) h.fail(415, "unsupported_image");
    if (image.width < MIN_SIDE || image.height < MIN_SIDE || image.width > MAX_SIDE || image.height > MAX_SIDE)
      h.fail(400, "invalid_image_size");
    const v = await version(bytes);
    await env.DB.batch([
      q(env, "INSERT INTO avatars(account,version,type,data,updated) VALUES(?,?,?,?,?) ON CONFLICT(account) DO UPDATE SET version=excluded.version,type=excluded.type,data=excluded.data,updated=excluded.updated", me.id, v, image.type, base64(bytes), now()),
      q(env, "UPDATE accounts SET avatar=? WHERE id=?", v, me.id),
    ]);
    return json({ avatar: v });
  }
  if (path === "/v1/me/avatar" && method === "DELETE") {
    await env.DB.batch([
      q(env, "DELETE FROM avatars WHERE account=?", me.id),
      q(env, "UPDATE accounts SET avatar=NULL WHERE id=?", me.id),
    ]);
    return json({ avatar: null });
  }
  const one = path.match(/^\/v1\/avatars\/([a-z0-9_]{3,30})\/([a-f0-9]{12})$/);
  if (one && method === "GET") {
    const row = await q(env, "SELECT a.id,a.visible,v.version,v.type,v.data FROM accounts a JOIN avatars v ON v.account=a.id WHERE a.handle_lower=?", one[1])
      .first<{ id: string; visible: number; version: string; type: string; data: string }>();
    // Unknown, hidden, replaced and blocked photos all answer the same way.
    if (!row || row.version !== one[2] || !(await mayView(env, me.id, row.id, row.visible))) h.fail(404, "avatar_not_found");
    return new Response(unbase64(row.data), {
      headers: {
        "content-type": row.type,
        // The address names one version, which never changes. Private: it needs a session.
        "cache-control": "private, max-age=31536000, immutable",
        "x-content-type-options": "nosniff",
        "content-security-policy": "default-src 'none'",
      },
    });
  }
  return null;
}
