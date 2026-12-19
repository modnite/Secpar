// Federation: people on different Secpar servers can be friends and use each other's computers.
//
// Each server signs what it sends with the key it already signs friends' access grants with, and
// the receiving server checks it against the sender's published keys
// (`/.well-known/jwks.json`). Someone from another server is kept here as a stand-in account
// ("sam@example.net") that can never sign in. A computer always trusts only its own server: a
// friend from elsewhere gets the same short-lived grant from the computer's server as a local
// friend, after their own server has vouched for who they are. docs/federation.md.
import { SignJWT, jwtVerify, createLocalJWKSet, decodeJwt, type JWK, type CryptoKey } from "jose";

interface Environment {
  DB: D1Database;
  PUBLIC_ORIGIN: string;
  /** "off" turns federation off. */
  FEDERATION?: string;
  /** Server names (host[:port]) this server refuses to federate with, separated by commas. */
  FEDERATION_BLOCK?: string;
}
export type User = { id: string; handle: string; name: string };
export type Signer = { privateKey: CryptoKey | Uint8Array; kid: string };
/** What a federated call asks of the server, and what the inbound handler needs from it. */
export type Local = {
  base: string;
  signing: () => Promise<Signer>;
  fail: (status: number, error: string) => never;
  /** The friend computers query, for a stand-in account. */
  friendComputers: (account: string) => Promise<unknown[]>;
  newRequest: (guest: string, body: Record<string, unknown>) => Promise<{ id: string; state: string; expires_in: number; permissions: string[] }>;
  requestRow: (id: string, guest: string) => Promise<Record<string, unknown> | null>;
  claim: (id: string, guest: string) => Promise<unknown>;
  revoke: (id: string, guest: string) => Promise<void>;
  /** Accounts whose apps should look again. */
  touch: (account: string) => void;
};

const q = (env: Environment, sql: string, ...values: (string | number | null)[]) => env.DB.prepare(sql).bind(...values);
const seconds = () => Math.floor(Date.now() / 1000);
const pair = (a: string, b: string) => (a < b ? [a, b] : [b, a]);
const ID = /^[a-f0-9-]{36}$/;
const NAME = /^[a-zA-Z0-9_]{3,30}$/;
const TYPES = new Set(["friend.request", "friend.accept", "friend.remove", "computers", "access.request", "access.get", "access.claim", "access.revoke"]);

class FederationError extends Error {
  constructor(readonly status: number, message: string) { super(message); }
}
function refuse(status: number, error: string): never {
  throw new FederationError(status, error);
}

function on(env: Environment): boolean {
  return env.FEDERATION !== "off";
}
function local(host: string): boolean {
  const h = host.toLowerCase().replace(/:\d+$/, "");
  if (h === "localhost" || [".local", ".lan", ".home.arpa", ".internal"].some((s) => h.endsWith(s))) return true;
  const o = h.split(".").map((p) => (/^\d{1,3}$/.test(p) ? Number(p) : NaN));
  return o.length === 4 && o.every((n) => n >= 0 && n <= 255) &&
    (o[0] === 127 || o[0] === 10 || (o[0] === 172 && o[1] >= 16 && o[1] <= 31) || (o[0] === 192 && o[1] === 168) || (o[0] === 100 && o[1] >= 64 && o[1] <= 127));
}
/** The origin of a server name as people type it after the "@": https, or http on a local network. */
export function serverOrigin(name: string): string | null {
  const host = name.trim().toLowerCase().replace(/\/+$/, "");
  if (!/^[a-z0-9.-]+(:\d{1,5})?$/.test(host) || host.length > 253 || !host.includes(".") && !host.startsWith("localhost")) return null;
  try {
    const url = new URL(`${local(host) ? "http" : "https"}://${host}`);
    return url.origin;
  } catch {
    return null;
  }
}
/** A server this one may talk to: not itself, not blocked, https unless both sit on a local network. */
function peerOk(env: Environment, base: string, peer: string): boolean {
  if (!on(env) || peer === base) return false;
  let url: URL;
  try { url = new URL(peer); } catch { return false; }
  if (url.origin !== peer) return false;
  const blocked = (env.FEDERATION_BLOCK ?? "").split(",").map((s) => s.trim().toLowerCase()).filter(Boolean);
  if (blocked.includes(url.host)) return false;
  if (url.protocol === "https:") return true;
  return url.protocol === "http:" && local(url.host) && new URL(base).protocol === "http:";
}
/** "sam@example.net" as a user name and a server origin, or null for a name on this server. */
export function remoteName(raw: string, base: string): { name: string; origin: string } | null {
  const at = raw.lastIndexOf("@");
  if (at <= 0) return null;
  const name = raw.slice(0, at), origin = serverOrigin(raw.slice(at + 1));
  if (!origin || !NAME.test(name)) return null;
  return origin === base ? null : { name: name.toLowerCase(), origin };
}
/** The stand-in account for someone on another server, made the first time they are seen. */
export async function shadow(env: Environment, origin: string, user: User): Promise<string> {
  if (!ID.test(user.id) || !NAME.test(user.handle) || typeof user.name !== "string") refuse(400, "invalid_user");
  const known = await q(env, "SELECT id FROM remote_accounts WHERE origin=? AND remote_id=?", origin, user.id).first<{ id: string }>();
  const handle = `${user.handle}@${new URL(origin).host}`;
  const name = user.name.slice(0, 80) || user.handle;
  if (known) {
    // A renamed account keeps its stand-in.
    await q(env, "UPDATE accounts SET handle=?,handle_lower=?,name=? WHERE id=?", handle, handle.toLowerCase(), name, known.id).run().catch(() => {});
    return known.id;
  }
  const id = crypto.randomUUID();
  await env.DB.batch([
    q(env, "INSERT INTO accounts(id,github_id,handle,handle_lower,name,visible) VALUES(?,?,?,?,?,0)", id, `fed:${origin}:${user.id}`, handle, handle.toLowerCase(), name),
    q(env, "INSERT INTO remote_accounts(id,origin,remote_id) VALUES(?,?,?)", id, origin, user.id),
  ]);
  return id;
}
/** Where a stand-in account lives, or null for an account of this server. */
export async function remoteOf(env: Environment, id: string): Promise<{ origin: string; remote_id: string } | null> {
  return q(env, "SELECT origin,remote_id FROM remote_accounts WHERE id=?", id).first<{ origin: string; remote_id: string }>();
}

/** One signed call to another server. Answers its JSON, or fails with 502 when it can't be reached. */
export async function send(env: Environment, local: Pick<Local, "base" | "signing">, peer: string, type: string, payload: Record<string, unknown>, fetcher: typeof fetch): Promise<Record<string, unknown>> {
  if (!peerOk(env, local.base, peer)) refuse(403, "server_not_allowed");
  const key = await local.signing();
  const token = await new SignJWT({ type, ...payload })
    .setProtectedHeader({ alg: "ES256", kid: key.kid, typ: "secpar-federation+jwt" })
    .setIssuer(local.base).setAudience(peer).setIssuedAt().setExpirationTime("60s").setJti(crypto.randomUUID())
    .sign(key.privateKey);
  let reply: Response;
  try {
    reply = await fetcher(`${peer}/v1/federation`, {
      method: "POST", redirect: "manual", signal: AbortSignal.timeout(8000),
      headers: { "content-type": "application/json" }, body: JSON.stringify({ token }),
    });
  } catch {
    return refuse(502, "server_unreachable");
  }
  const text = await reply.text().catch(() => "");
  let data: Record<string, unknown> = {};
  try { data = text.length <= 262144 ? JSON.parse(text) : {}; } catch { /* not JSON */ }
  if (!reply.ok) refuse(reply.status === 404 || reply.status === 403 || reply.status === 409 ? reply.status : 502, typeof data.error === "string" ? data.error : "server_error");
  return data;
}

/** The sender's keys, from its fixed address. Bounded, never cached. */
async function keysOf(peer: string, fetcher: typeof fetch) {
  let reply: Response;
  try {
    reply = await fetcher(`${peer}/.well-known/jwks.json`, { redirect: "manual", signal: AbortSignal.timeout(5000) });
  } catch {
    return refuse(502, "server_unreachable");
  }
  const text = await reply.text();
  if (!reply.ok || text.length > 8192) refuse(401, "bad_server_keys");
  const set = JSON.parse(text) as { keys?: JWK[] };
  if (!Array.isArray(set.keys) || !set.keys.length || set.keys.length > 5) refuse(401, "bad_server_keys");
  return createLocalJWKSet({ keys: set.keys! });
}

/** `POST /v1/federation`: one signed call from another server. */
export async function inbound(request: Request, env: Environment, local: Local, fetcher: typeof fetch): Promise<Response> {
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "cache-control": "no-store" } });
  try {
    if (!on(env)) refuse(404, "federation_off");
    const raw = await request.text();
    if (raw.length > 8192) refuse(413, "too_large");
    const token = (JSON.parse(raw) as { token?: unknown }).token;
    if (typeof token !== "string" || token.length > 6000) return refuse(400, "invalid_token");
    let claimed: string;
    try { claimed = String(decodeJwt(token).iss ?? ""); } catch { return refuse(400, "invalid_token"); }
    if (!peerOk(env, local.base, claimed)) refuse(403, "server_not_allowed");
    const keys = await keysOf(claimed, fetcher);
    let claims: Record<string, unknown>;
    try {
      ({ payload: claims } = await jwtVerify(token, keys, { issuer: claimed, audience: local.base, algorithms: ["ES256"], typ: "secpar-federation+jwt", maxTokenAge: "90s" }));
    } catch {
      return refuse(401, "invalid_signature");
    }
    const jti = String(claims.jti ?? "");
    if (!jti || jti.length > 64) refuse(400, "invalid_token");
    const fresh = await q(env, "INSERT INTO federation_seen(jti,expires) VALUES(?,?) ON CONFLICT DO NOTHING RETURNING jti", `${claimed} ${jti}`, seconds() + 300).first();
    if (!fresh) refuse(409, "replayed");
    const type = String(claims.type ?? "");
    if (!TYPES.has(type)) refuse(400, "unknown_type");
    const from = claims.from as User | undefined;
    if (!from || typeof from !== "object") refuse(400, "invalid_user");
    return json(await dispatch(env, local, claimed, type, from as User, claims));
  } catch (error) {
    if (error instanceof FederationError) return json({ error: error.message }, error.status);
    if (error instanceof Error && error.constructor?.name === "ApiError") return json({ error: error.message }, (error as Error & { status: number }).status ?? 400);
    return json({ error: "internal_error" }, 500);
  }
}

async function dispatch(env: Environment, local: Local, origin: string, type: string, from: User, c: Record<string, unknown>): Promise<unknown> {
  if (type === "friend.request") {
    const name = typeof c.to === "string" ? c.to.toLowerCase() : "";
    const target = NAME.test(name) ? await q(env, "SELECT a.id,a.handle,a.name FROM accounts a WHERE a.handle_lower=? AND NOT EXISTS(SELECT 1 FROM remote_accounts r WHERE r.id=a.id)", name).first<User>() : null;
    if (!target) refuse(404, "account_unavailable");
    const stand = await shadow(env, origin, from);
    if (await q(env, "SELECT 1 FROM blocks WHERE (owner=? AND blocked=?) OR (owner=? AND blocked=?)", target.id, stand, stand, target.id).first()) refuse(404, "account_unavailable");
    const [a, b] = pair(stand, target.id);
    // Someone here who already asked them makes it mutual.
    const mutual = await q(env, "UPDATE friends SET state='accepted' WHERE a=? AND b=? AND requester=? AND state='pending'", a, b, target.id).run();
    if (!mutual.meta.changes) await q(env, "INSERT INTO friends(a,b,requester,state) VALUES(?,?,?,'pending') ON CONFLICT(a,b) DO NOTHING", a, b, stand).run();
    local.touch(target.id);
    return { user: target, state: mutual.meta.changes ? "accepted" : "pending" };
  }
  const stand = await q(env, "SELECT id FROM remote_accounts WHERE origin=? AND remote_id=?", origin, from.id).first<{ id: string }>();
  if (!stand) refuse(404, "account_unavailable");
  const me = stand.id;
  const target = typeof c.to === "string" && ID.test(c.to) ? c.to : "";
  if (type === "friend.accept") {
    const [a, b] = pair(me, target);
    const changed = await q(env, "UPDATE friends SET state='accepted' WHERE a=? AND b=? AND requester=? AND state='pending'", a, b, target).run();
    if (!changed.meta.changes) refuse(404, "request_not_found");
    local.touch(target);
    return { state: "accepted" };
  }
  if (type === "friend.remove") {
    const [a, b] = pair(me, target);
    await env.DB.batch([
      q(env, "DELETE FROM friends WHERE a=? AND b=?", a, b),
      q(env, "UPDATE connection_requests SET state='revoked' WHERE (owner=? AND guest=?) OR (owner=? AND guest=?)", me, target, target, me),
    ]);
    local.touch(target);
    return { removed: true };
  }
  if (type === "computers") return { computers: await local.friendComputers(me) };
  if (type === "access.request") return local.newRequest(me, c);
  const id = typeof c.id === "string" && ID.test(c.id) ? c.id : refuse(400, "invalid_request");
  if (type === "access.get") return (await local.requestRow(id, me)) ?? refuse(404, "request_not_found");
  if (type === "access.claim") return local.claim(id, me);
  await local.revoke(id, me);
  return { state: "revoked" };
}

/** Asks for someone on another server. Answers their account there and the friendship's state. */
export async function befriend(env: Environment, local: Local, me: User, who: { name: string; origin: string }, fetcher: typeof fetch): Promise<string> {
  const answer = await send(env, local, who.origin, "friend.request", { from: me, to: who.name }, fetcher);
  const user = answer.user as User;
  const stand = await shadow(env, who.origin, user);
  const [a, b] = pair(me.id, stand);
  const state = answer.state === "accepted" ? "accepted" : "pending";
  await q(env, "INSERT INTO friends(a,b,requester,state) VALUES(?,?,?,?) ON CONFLICT(a,b) DO UPDATE SET state=excluded.state", a, b, me.id, state).run();
  return state;
}

/** Friends' computers on other servers, for this account. One call per server; a server that
 * doesn't answer just leaves its computers out. */
export async function remoteComputers(env: Environment, local: Local, me: User, fetcher: typeof fetch): Promise<Record<string, unknown>[]> {
  if (!on(env)) return [];
  const friends = await q(env, "SELECT r.id,r.origin,r.remote_id,x.handle FROM friends f JOIN remote_accounts r ON r.id=CASE WHEN f.a=? THEN f.b ELSE f.a END JOIN accounts x ON x.id=r.id WHERE (f.a=? OR f.b=?) AND f.state='accepted'", me.id, me.id, me.id)
    .all<{ id: string; origin: string; remote_id: string; handle: string }>();
  const byServer = new Map<string, Map<string, { id: string; handle: string }>>();
  for (const f of friends.results) {
    if (!byServer.has(f.origin)) byServer.set(f.origin, new Map());
    byServer.get(f.origin)!.set(f.remote_id, { id: f.id, handle: f.handle });
  }
  const out: Record<string, unknown>[] = [];
  await Promise.all([...byServer].slice(0, 16).map(async ([origin, known]) => {
    try {
      const answer = await send(env, local, origin, "computers", { from: me }, fetcher);
      const rows = Array.isArray(answer.computers) ? (answer.computers as Record<string, unknown>[]).slice(0, 64) : [];
      for (const row of rows) {
        const owner = known.get(String(row.owner));
        if (!owner || typeof row.id !== "string" || !ID.test(row.id)) continue;
        await q(env, "INSERT INTO remote_computers(id,origin,owner,seen) VALUES(?,?,?,?) ON CONFLICT(id) DO UPDATE SET origin=excluded.origin,owner=excluded.owner,seen=excluded.seen", row.id, origin, owner.id, seconds()).run();
        out.push({ ...row, owner: owner.id, owner_handle: owner.handle });
      }
    } catch {
      // That server is down or refused: its computers are left out this time.
    }
  }));
  return out;
}

/** The server a friend's computer lives on, when it isn't this one. */
export async function computerServer(env: Environment, computer: string): Promise<string | null> {
  return (await q(env, "SELECT origin FROM remote_computers WHERE id=?", computer).first<{ origin: string }>())?.origin ?? null;
}
/** The server an access request lives on, when it was made on another one for this account. */
export async function requestServer(env: Environment, id: string, guest: string): Promise<string | null> {
  return (await q(env, "SELECT origin FROM remote_requests WHERE id=? AND guest=?", id, guest).first<{ origin: string }>())?.origin ?? null;
}
export async function rememberRequest(env: Environment, id: string, origin: string, guest: string, computer: string) {
  await q(env, "INSERT INTO remote_requests(id,origin,guest,computer,expires) VALUES(?,?,?,?,?) ON CONFLICT(id) DO NOTHING", id, origin, guest, computer, seconds() + 9 * 3600).run();
}
export function cleanupStatements(env: Environment) {
  const now = seconds();
  return [
    q(env, "DELETE FROM federation_seen WHERE expires<=?", now),
    q(env, "DELETE FROM remote_requests WHERE expires<=?", now),
    q(env, "DELETE FROM remote_computers WHERE seen<?", now - 30 * 86400),
  ];
}
