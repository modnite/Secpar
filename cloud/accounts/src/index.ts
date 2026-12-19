import { friendComputers, hostRoutes } from "./hosts";
import * as federation from "./federation";
import * as relays from "./relays";
import { deviceKeyRoutes, deviceRoutes } from "./devices";
import { EFFECTIVE, flags, friendSettings, saveSettings } from "./settings";
import { passwordRoutes } from "./passwords";
import { securityRoutes } from "./security";
import { avatarRoutes } from "./avatars";
import { cleanupLinked, deviceName, endSession, linkedRoutes, platformOf, touch } from "./linked";
import { Events, connect, poke, related } from "./events";
export { Events };
import { SignJWT, importJWK, calculateJwkThumbprint, type JWK } from "jose";

export interface Env {
  DB: D1Database;
  PUBLIC_ORIGIN: string;
  GRANT_PRIVATE_JWK: string;
  RESEND_API_KEY?: string;
  MAIL_LOG?: string;
  /** "off" turns federation with other Secpar servers off (docs/federation.md). */
  FEDERATION?: string;
  /** Servers (host[:port]) this one refuses to federate with, separated by commas. */
  FEDERATION_BLOCK?: string;
  /** "off" hides community relays and refuses new ones. */
  COMMUNITY_RELAYS?: string;
  EMAIL_FROM?: string;
  RELAY?: { credentials(): Promise<string> };
  EVENTS?: DurableObjectNamespace;
}
/** Accounts whose apps should look again after this request: `spread` also tells their friends. */
export type Touched = { direct: Set<string>; spread: Set<string> };
type Account = { id: string; handle: string; name: string; visible: number; avatar: string | null };
type Grant = {
  id: string;
  computer: string;
  owner: string;
  guest: string;
  requested: string;
  approved: string | null;
  state: string;
  expires: number;
};
const permissions = new Set([
  "view",
  "audio",
  "gamepad",
  "keyboard",
  "mouse",
  "clipboard",
  "files",
  "browse",
  "mic",
  "cam",
]);
const STATE = "__Host-secpar-oauth";
const seconds = () => Math.floor(Date.now() / 1000);
const random = () =>
  Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
const response = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
    },
  });
function deny(status: number, error: string): never {
  throw new ApiError(status, error);
}
class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}
const q = (env: Env, sql: string, ...values: (string | number | null)[]) =>
  env.DB.prepare(sql).bind(...values);
const pair = (a: string, b: string) => (a < b ? [a, b] : [b, a]);
/** A name or address that can't leave the local network: a self-hosted server there may use plain http. */
export function localHost(host: string): boolean {
  const h = host.toLowerCase();
  if (h === "localhost" || h === "[::1]" || [".local", ".lan", ".home.arpa", ".internal"].some((s) => h.endsWith(s))) return true;
  const o = h.split(".").map((p) => (/^\d{1,3}$/.test(p) ? Number(p) : NaN));
  if (o.length !== 4 || o.some((n) => !(n >= 0 && n <= 255))) return false;
  return o[0] === 127 || o[0] === 10 || (o[0] === 172 && o[1] >= 16 && o[1] <= 31) || (o[0] === 192 && o[1] === 168) || (o[0] === 100 && o[1] >= 64 && o[1] <= 127);
}
function origin(env: Env): string {
  const url = new URL(env.PUBLIC_ORIGIN);
  if (
    (url.protocol !== "https:" && !(url.protocol === "http:" && localHost(url.hostname))) ||
    url.hostname.endsWith(".invalid") ||
    url.username ||
    url.password ||
    url.pathname !== "/" ||
    url.search ||
    url.hash
  )
    deny(503, "account_service_not_configured");
  return url.origin;
}
export async function hash(value: string): Promise<string> {
  return Array.from(
    new Uint8Array(
      await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value)),
    ),
  )
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}
async function body(request: Request, max = 8192): Promise<Record<string, unknown>> {
  if (Number(request.headers.get("content-length") ?? 0) > max)
    deny(413, "request_too_large");
  // Bound streaming bodies too: Content-Length is not trusted.
  const reader = request.body?.getReader();
  if (!reader) deny(400, "body_required");
  let total = 0;
  const chunks: Uint8Array[] = [];
  while (true) {
    const next = await reader.read();
    if (next.done) break;
    total += next.value.length;
    if (total > max) {
      await reader.cancel();
      deny(413, "request_too_large");
    }
    chunks.push(next.value);
  }
  const data = new Uint8Array(total);
  let at = 0;
  for (const c of chunks) {
    data.set(c, at);
    at += c.length;
  }
  const decoded = new TextDecoder().decode(data);
  try {
    const v: unknown = JSON.parse(decoded);
    if (!v || typeof v !== "object" || Array.isArray(v))
      deny(400, "invalid_json");
    return v as Record<string, unknown>;
  } catch {
    return deny(400, "invalid_json");
  }
}
function text(value: unknown, max = 80): string {
  if (typeof value !== "string" || !value.trim() || value.length > max)
    deny(400, "invalid_value");
  return value.trim();
}
function perms(value: unknown): string[] {
  if (
    !Array.isArray(value) ||
    !value.length ||
    value.length > 9 ||
    !value.every((p) => typeof p === "string" && permissions.has(p))
  )
    deny(400, "invalid_permissions");
  return [...new Set(value as string[])].sort();
}
/** A percent-encoded header value as text, or "" (headers carry ASCII only). */
function headerText(value: string | null): string {
  try { return value ? decodeURIComponent(value) : ""; } catch { return ""; }
}
async function user(request: Request, env: Env): Promise<Account> {
  const token = request.headers
    .get("authorization")
    ?.match(/^Bearer ([a-f0-9]{64})$/)?.[1];
  if (!token) deny(401, "sign_in_required");
  const row = await q(
    env,
    "SELECT a.id,a.handle,a.name,a.visible,a.avatar FROM sessions s JOIN accounts a ON a.id=s.user_id WHERE s.hash=? AND s.expires>?",
    await hash(token),
    seconds(),
  ).first<Account>();
  if (!row) deny(401, "session_expired");
  await touch(env, await hash(token), deviceName(headerText(request.headers.get("x-secpar-device"))), platformOf(request.headers.get("x-secpar-platform")));
  return row;
}
async function blocked(env: Env, a: string, b: string): Promise<boolean> {
  return !!(await q(
    env,
    "SELECT 1 FROM blocks WHERE (owner=? AND blocked=?) OR (owner=? AND blocked=?)",
    a,
    b,
    b,
    a,
  ).first());
}
async function friends(env: Env, a: string, b: string): Promise<boolean> {
  const [low, high] = pair(a, b);
  return (
    !(await blocked(env, a, b)) &&
    !!(await q(
      env,
      "SELECT 1 FROM friends WHERE a=? AND b=? AND state='accepted'",
      low,
      high,
    ).first())
  );
}
async function signing(env: Env) {
  let jwk: JWK;
  try {
    jwk = JSON.parse(env.GRANT_PRIVATE_JWK);
  } catch {
    return deny(503, "signing_not_configured");
  }
  if (jwk.kty !== "EC" || jwk.crv !== "P-256" || !jwk.d || !jwk.x || !jwk.y)
    deny(503, "invalid_signing_key");
  const publicKey: JWK = {
    kty: "EC",
    crv: "P-256",
    x: jwk.x,
    y: jwk.y,
    alg: "ES256",
    use: "sig",
  };
  const kid = await calculateJwkThumbprint(publicKey);
  return {
    privateKey: await importJWK(jwk, "ES256"),
    publicKey: { ...publicKey, kid },
    kid,
  };
}
// Usernames are 3 to 30 letters, digits or underscores and are unique without regard to case.
const USERNAME = /^[a-z0-9_]{3,30}$/;
async function limit(
  request: Request,
  env: Env,
  operation: string,
  max: number,
) {
  const key = `${operation}:${Math.floor(seconds() / 60)}:${await hash(request.headers.get("cf-connecting-ip") ?? "local")}`;
  const row = await q(
    env,
    "INSERT INTO rate_limits(key,count,expires) VALUES(?,1,?) ON CONFLICT(key) DO UPDATE SET count=count+1 RETURNING count",
    key,
    seconds() + 120,
  ).first<{ count: number }>();
  if (!row || row.count > max) deny(429, "rate_limited");
}

/** What one account asks of a friend's computer here. `guest` may stand in for someone on
 * another server (federation), whose server sent the request for them. */
async function newRequest(env: Env, guest: string, b: Record<string, unknown>) {
  const computer = text(b.computer),
    requested = perms(b.permissions);
  const host = await q(env, "SELECT owner FROM computers WHERE id=?", computer).first<{ owner: string }>();
  if (!host || !(await friends(env, host.owner, guest))) deny(403, "friend_access_required");
  const policy = await friendSettings(env, host.owner, guest);
  // A view only friend never gets keyboard or mouse, whatever the app asks for.
  const allowed = requested.filter((p) => (p !== "keyboard" || policy.keyboard) && (p !== "mouse" || policy.mouse) && (p !== "browse" || policy.browse) && (p !== "mic" || policy.mic) && (p !== "cam" || policy.cam));
  if (!allowed.length) deny(403, "input_not_allowed");
  const id = crypto.randomUUID();
  const auto = policy.connect === "always";
  // A card thumbnail: owners' apps don't announce it as someone using the computer. Only a
  // view-only request can be one.
  const preview = b.preview === true && allowed.every((p) => p === "view") ? 1 : 0;
  await q(
    env,
    "INSERT INTO connection_requests(id,computer,owner,guest,requested,approved,state,expires,preview) VALUES(?,?,?,?,?,?,?,?,?)",
    id, computer, host.owner, guest, JSON.stringify(allowed), auto ? JSON.stringify(allowed) : null, auto ? "approved" : "pending", seconds() + 300, preview,
  ).run();
  return { id, state: auto ? "approved" : "pending", expires_in: 300, permissions: allowed };
}
/** The guest takes an approved request: a grant good for a minute, and where to reach the computer. */
async function claimRequest(env: Env, row: Grant, guest: string, base: string) {
  if (row.guest !== guest) deny(403, "intended_guest_required");
  const active = row.expires > seconds() && (await friends(env, row.owner, row.guest));
  if (!active) deny(403, "access_expired_or_revoked");
  // The host must be online, switched on for friends, and have said where to reach it.
  const host = await q(
    env,
    "SELECT pc,relay,certificate_fp FROM host_keys WHERE computer=? AND sharing=1 AND last_seen>? AND pc IS NOT NULL AND relay IS NOT NULL",
    row.computer,
    seconds() - 90,
  ).first<{ pc: string; relay: string; certificate_fp: string }>();
  if (!host) deny(409, "host_not_sharing");
  const key = await signing(env);
  const claimed = await q(
    env,
    "UPDATE connection_requests SET state='claimed',expires=? WHERE id=? AND state='approved' AND expires>? RETURNING approved",
    seconds() + 8 * 3600,
    row.id,
    seconds(),
  ).first<{ approved: string }>();
  if (!claimed) deny(409, "grant_not_available");
  const expires = Math.min(seconds() + 60, row.expires);
  const token = await new SignJWT({
    permissions: JSON.parse(claimed.approved),
  })
    .setProtectedHeader({ alg: "ES256", kid: key.kid, typ: "JWT" })
    .setIssuer(base)
    .setAudience(row.computer)
    .setSubject(row.guest)
    .setJti(row.id)
    .setIssuedAt()
    .setExpirationTime(expires)
    .sign(key.privateKey);
  return {
    grant: token,
    expires_at: expires,
    host: { pc: host.pc, relay: host.relay, fingerprint: host.certificate_fp },
  };
}
export async function handle(
  request: Request,
  env: Env,
  providerFetch: typeof fetch = fetch,
  touched?: Touched,
): Promise<Response> {
  try {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method;
    if (path === "/health" && method === "GET")
      return response({ service: "secpar-accounts", version: 1 });
    const base = origin(env);
    if (url.origin !== base) deny(400, "wrong_origin");
    if (path === "/.well-known/jwks.json" && method === "GET") {
      const key = await signing(env);
      return response({ keys: [key.publicKey] });
    }
    const local: federation.Local = {
      base,
      signing: () => signing(env),
      fail: deny,
      friendComputers: (account) => friendComputers(env, account),
      newRequest: (guest, b) => newRequest(env, guest, b),
      requestRow: async (id, guest) => {
        const row = await q(env, "SELECT * FROM connection_requests WHERE id=? AND guest=?", id, guest).first<Grant>();
        if (!row) return null;
        const active = row.expires > seconds() && (await friends(env, row.owner, row.guest));
        return { ...row, active: active && row.state === "claimed" };
      },
      claim: async (id, guest) => {
        const row = await q(env, "SELECT * FROM connection_requests WHERE id=? AND guest=?", id, guest).first<Grant>();
        if (!row) deny(404, "request_not_found");
        return claimRequest(env, row, guest, base);
      },
      revoke: async (id, guest) => {
        await q(env, "UPDATE connection_requests SET state='revoked' WHERE id=? AND guest=?", id, guest).run();
      },
      touch: (account) => touched?.direct.add(account),
    };
    if (path === "/v1/federation" && method === "POST") {
      await limit(request, env, "federation", 600);
      return federation.inbound(request, env, local, providerFetch);
    }
    const passwordResponse = await passwordRoutes(request, env, providerFetch);
    if (passwordResponse) return passwordResponse;
    const hostApi = {body,fail:deny,hash,limit:(r:Request,_env:unknown,operation:string,maximum:number)=>limit(r,env,operation,maximum),changed:(owner:string)=>{touched?.spread.add(owner);}};
    const machineResponse=await hostRoutes(request,env,null,hostApi);
    if(machineResponse)return machineResponse;
    const deviceKeyResponse = await deviceKeyRoutes(request, env, { ...hostApi, signing: () => signing(env) });
    if (deviceKeyResponse) return deviceKeyResponse;
    const me = await user(request, env);
    if (path === "/v1/events" && method === "GET") {
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") deny(426, "websocket_required");
      return connect(env, me.id, request);
    }
    if (method !== "GET" && touched) {
      // A change by this account: its own apps and everyone it is friends with look again.
      // Taken before the change too, so someone just removed still hears about it.
      touched.spread.add(me.id);
      for (const other of await related(env, me.id)) touched.direct.add(other);
    }
    const securityResponse = await securityRoutes(request, env, me, hostApi);
    if (securityResponse) return securityResponse;
    const linkedResponse = await linkedRoutes(request, env, me, hostApi);
    if (linkedResponse) return linkedResponse;
    const avatarResponse = await avatarRoutes(request, env, me, hostApi);
    if (avatarResponse) return avatarResponse;
    const relayResponse = await relays.relayRoutes(request, env, me, hostApi);
    if (relayResponse) return relayResponse;
    const ownerHostResponse=await hostRoutes(request,env,me,hostApi);
    if(ownerHostResponse)return ownerHostResponse;
    const deviceResponse = await deviceRoutes(request, env, me, { ...hostApi, signing: () => signing(env) });
    if (deviceResponse) return deviceResponse;
    if (path === "/v1/me" && method === "GET")
      return response({ ...me, visible: !!me.visible });
    if (path === "/v1/me/visibility" && method === "PUT") {
      const visible = (await body(request)).visible;
      if (typeof visible !== "boolean") deny(400, "invalid_value");
      await q(env, "UPDATE accounts SET visible=? WHERE id=?", visible ? 1 : 0, me.id).run();
      return response({ visible });
    }
    if (path === "/v1/directory" && method === "GET") {
      await limit(request, env, "directory", 60);
      const search = (url.searchParams.get("q") ?? "").trim().replace(/^@/, "").toLowerCase();
      const after = (url.searchParams.get("after") ?? "").toLowerCase();
      if (
        (search && !/^[a-z0-9_]{1,30}$/.test(search)) ||
        (after && !/^[a-z0-9_]{1,30}$/.test(after))
      )
        return response([]);
      const rows = await q(
        env,
        "SELECT x.id,x.handle,x.name,x.avatar,x.handle_lower AS lower,f.state,f.requester FROM accounts x LEFT JOIN friends f ON f.a=MIN(x.id,?) AND f.b=MAX(x.id,?) WHERE x.visible=1 AND x.id<>? AND x.handle_lower LIKE ? ESCAPE '!' AND x.handle_lower>? AND NOT EXISTS(SELECT 1 FROM blocks z WHERE (z.owner=? AND z.blocked=x.id) OR (z.owner=x.id AND z.blocked=?)) ORDER BY x.handle_lower LIMIT 20",
        me.id,
        me.id,
        me.id,
        search.replaceAll("_", "!_") + "%",
        after,
        me.id,
        me.id,
      ).all<{ id: string; handle: string; name: string; lower: string; state: string | null; requester: string | null; avatar: string | null }>();
      return response(
        rows.results.map((r) => ({
          handle: r.handle,
          name: r.name,
          avatar: r.avatar,
          cursor: r.lower,
          relation: !r.state ? "none" : r.state === "accepted" ? "friend" : r.requester === me.id ? "requested" : "incoming",
        })),
      );
    }
    if (path === "/auth/logout" && method === "POST") {
      const token = request.headers.get("authorization")?.match(/^Bearer ([a-f0-9]{64})$/)?.[1] ?? "";
      // Signing out also unpairs this device from the account's computers.
      await env.DB.batch(endSession(env, await hash(token), "signed_out"));
      return new Response(null, { status: 204, headers: { "cache-control": "no-store" } });
    }
    if (path === "/v1/friends" && method === "GET") {
      const rows = await q(
        env,
        "SELECT x.id,x.handle,x.name,x.avatar,f.state,f.requester,COALESCE(s.input,'view') AS input,COALESCE(s.connect,'ask') AS connect,"+EFFECTIVE+" FROM friends f JOIN accounts x ON x.id=CASE WHEN f.a=? THEN f.b ELSE f.a END LEFT JOIN friend_settings s ON s.owner=? AND s.friend=x.id WHERE (f.a=? OR f.b=?) AND NOT EXISTS(SELECT 1 FROM blocks z WHERE (z.owner=? AND z.blocked=x.id) OR (z.owner=x.id AND z.blocked=?))",
        me.id,
        me.id,
        me.id,
        me.id,
        me.id,
        me.id,
      ).all();
      return response(flags(rows.results));
    }
    const settings = path.match(/^\/v1\/friends\/([^/]+)\/settings$/);
    if (settings && ["GET", "PUT"].includes(method)) {
      const other = settings[1];
      if (!(await friends(env, me.id, other))) deny(404, "account_unavailable");
      if (method === "PUT") {
        if (!(await saveSettings(env, me.id, other, await body(request)))) deny(400, "invalid_value");
      }
      return response(await friendSettings(env, me.id, other));
    }
    const byName = path.match(/^\/v1\/friends\/by-username\/([^/]+)$/);
    if (byName && method === "PUT") {
      await limit(request, env, "friend", 20);
      let name = "";
      try {
        name = decodeURIComponent(byName[1]).trim().replace(/^@/, "").toLowerCase();
      } catch {
        // An undecodable name matches nobody.
      }
      // "sam@example.net": someone on another Secpar server.
      const remote = federation.remoteName(name, base);
      if (remote) {
        const state = await federation.befriend(env, local, { id: me.id, handle: me.handle, name: me.name }, remote, providerFetch)
          .catch((e) => deny(e?.status === 404 ? 404 : e?.status === 403 ? 403 : 502, e?.status === 404 ? "account_unavailable" : e?.message ?? "server_unreachable"));
        return response({ state }, 202);
      }
      if (name.endsWith(`@${new URL(base).host}`)) name = name.slice(0, name.lastIndexOf("@"));
      // Unknown, blocked, self and malformed names all answer the same way.
      const other = USERNAME.test(name)
        ? await q(
            env,
            "SELECT id FROM accounts WHERE handle_lower=?",
            name,
          ).first<{ id: string }>()
        : null;
      if (!other || other.id === me.id || (await blocked(env, me.id, other.id)))
        deny(404, "account_unavailable");
      const [a, b] = pair(me.id, other.id);
      await q(
        env,
        "INSERT INTO friends(a,b,requester,state) VALUES(?,?,?,'pending') ON CONFLICT(a,b) DO NOTHING",
        a,
        b,
        me.id,
      ).run();
      return response({ state: "pending" }, 202);
    }
    const friend = path.match(/^\/v1\/friends\/([^/]+)(?:\/(accept))?$/);
    if (friend) {
      const other = friend[1];
      if (other === me.id) deny(400, "cannot_friend_yourself");
      if (
        !(await q(env, "SELECT 1 FROM accounts WHERE id=?", other).first()) ||
        (await blocked(env, me.id, other))
      )
        deny(404, "account_unavailable");
      const [a, b] = pair(me.id, other);
      if (method === "PUT" && !friend[2]) {
        await limit(request, env, "friend", 20);
        await q(
          env,
          "INSERT INTO friends(a,b,requester,state) VALUES(?,?,?,'pending') ON CONFLICT(a,b) DO NOTHING",
          a,
          b,
          me.id,
        ).run();
        return response({ state: "pending" }, 202);
      }
      const remote = await federation.remoteOf(env, other);
      if (method === "POST" && friend[2]) {
        // Their server hears first, so both sides agree.
        if (remote && (await q(env, "SELECT 1 FROM friends WHERE a=? AND b=? AND requester<>? AND state='pending'", a, b, me.id).first()))
          await federation.send(env, local, remote.origin, "friend.accept", { from: { id: me.id, handle: me.handle, name: me.name }, to: remote.remote_id }, providerFetch)
            .catch((e) => deny(e?.status === 404 ? 404 : 502, e?.status === 404 ? "incoming_request_not_found" : "server_unreachable"));
        const changed = await q(
          env,
          "UPDATE friends SET state='accepted' WHERE a=? AND b=? AND requester<>? AND state='pending'",
          a,
          b,
          me.id,
        ).run();
        if (!changed.meta.changes) deny(404, "incoming_request_not_found");
        return response({ state: "accepted" });
      }
      if (method === "DELETE" && !friend[2]) {
        // Best effort: their server may be down, and this side forgets them either way.
        if (remote) await federation.send(env, local, remote.origin, "friend.remove", { from: { id: me.id, handle: me.handle, name: me.name }, to: remote.remote_id }, providerFetch).catch(() => {});
        await env.DB.batch([
          q(env, "DELETE FROM friends WHERE a=? AND b=?", a, b),
          q(
            env,
            "UPDATE connection_requests SET state='revoked' WHERE (owner=? AND guest=?) OR (owner=? AND guest=?)",
            me.id,
            other,
            other,
            me.id,
          ),
        ]);
        return response({ removed: true });
      }
    }
    if (path === "/v1/blocks" && method === "GET") {
      return response(
        (
          await q(
            env,
            "SELECT a.id,a.handle,a.name FROM blocks b JOIN accounts a ON a.id=b.blocked WHERE b.owner=? ORDER BY a.handle",
            me.id,
          ).all()
        ).results,
      );
    }
    const block = path.match(/^\/v1\/blocks\/([^/]+)$/);
    if (block && method === "DELETE") {
      await q(
        env,
        "DELETE FROM blocks WHERE owner=? AND blocked=?",
        me.id,
        block[1],
      ).run();
      return response({ unblocked: true });
    }
    if (block && method === "PUT") {
      const other = block[1];
      if (other === me.id) deny(400, "cannot_block_yourself");
      if (!(await q(env, "SELECT 1 FROM accounts WHERE id=?", other).first()))
        deny(404, "account_unavailable");
      const [a, b] = pair(me.id, other);
      const remote = await federation.remoteOf(env, other);
      if (remote) await federation.send(env, local, remote.origin, "friend.remove", { from: { id: me.id, handle: me.handle, name: me.name }, to: remote.remote_id }, providerFetch).catch(() => {});
      await env.DB.batch([
        q(
          env,
          "INSERT INTO blocks(owner,blocked) VALUES(?,?) ON CONFLICT DO NOTHING",
          me.id,
          other,
        ),
        q(env, "DELETE FROM friends WHERE a=? AND b=?", a, b),
        q(
          env,
          "UPDATE connection_requests SET state='revoked' WHERE (owner=? AND guest=?) OR (owner=? AND guest=?)",
          me.id,
          other,
          other,
          me.id,
        ),
      ]);
      return response({ blocked: true });
    }
    if (path === "/v1/computers") {
      if (method === "GET")
        return response(
          (
            await q(
              env,
              "SELECT id,name,platform FROM computers WHERE owner=?",
              me.id,
            ).all()
          ).results,
        );
      if (method === "POST") {
        const b = await body(request),
          name = text(b.name),
          platform = text(b.platform);
        if (!["windows", "linux", "macos"].includes(platform))
          deny(400, "invalid_host_platform");
        const id = crypto.randomUUID();
        await q(
          env,
          "INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)",
          id,
          me.id,
          name,
          platform,
          seconds(),
        ).run();
        return response({ id, name, platform }, 201);
      }
    }
    // "Send logs" in the apps: one device's connection and hosting logs, kept for diagnosis.
    if (path === "/v1/diagnostics" && method === "POST") {
      await limit(request, env, "diagnostics", 6);
      const b = await body(request, 2_000_000);
      const device = text(b.device),
        platform = text(b.platform, 20),
        version = text(b.version, 40);
      const files = b.files;
      if (!files || typeof files !== "object" || Array.isArray(files)) deny(400, "invalid_value");
      const entries = Object.entries(files as Record<string, unknown>);
      if (!entries.length || entries.length > 8 || entries.some(([k, v]) => !/^[A-Za-z0-9._-]{1,40}$/.test(k) || typeof v !== "string"))
        deny(400, "invalid_value");
      const id = crypto.randomUUID();
      await q(
        env,
        "INSERT INTO diagnostics(id,account,device,platform,version,created,files) VALUES(?,?,?,?,?,?,?)",
        id,
        me.id,
        device,
        platform,
        version,
        seconds(),
        JSON.stringify(Object.fromEntries(entries)),
      ).run();
      return response({ id }, 201);
    }
    if (path === "/v1/friend-computers" && method === "GET") {
      const here = await friendComputers(env, me.id);
      const elsewhere = await federation.remoteComputers(env, local, { id: me.id, handle: me.handle, name: me.name }, providerFetch);
      return response([...here, ...elsewhere]);
    }
    if (path === "/v1/requests" && method === "POST") {
      await limit(request, env, "connection", 20);
      const b = await body(request);
      // A friend's computer on another server: that server keeps the request.
      const elsewhere = await federation.computerServer(env, text(b.computer));
      if (elsewhere) {
        const answer = await federation.send(env, local, elsewhere, "access.request", { from: { id: me.id, handle: me.handle, name: me.name }, computer: text(b.computer), permissions: perms(b.permissions), preview: b.preview === true }, providerFetch)
          .catch((e) => deny(e?.status === 403 ? 403 : 502, e?.status === 403 ? e.message : "server_unreachable"));
        if (typeof answer.id !== "string" || !/^[a-f0-9-]{36}$/.test(answer.id)) deny(502, "server_error");
        await federation.rememberRequest(env, answer.id, elsewhere, me.id, text(b.computer));
        return response(answer, 201);
      }
      return response(await newRequest(env, me.id, b), 201);
    }
    if (path === "/v1/requests" && method === "GET")
      return response(
        (
          await q(
            env,
            "SELECT r.*,g.handle AS guest_handle,g.avatar AS guest_avatar,o.handle AS owner_handle,o.avatar AS owner_avatar,c.name AS computer_name FROM connection_requests r JOIN accounts g ON g.id=r.guest JOIN accounts o ON o.id=r.owner LEFT JOIN computers c ON c.id=r.computer WHERE (r.owner=? OR r.guest=?) AND r.expires>? ORDER BY r.expires",
            me.id,
            me.id,
            seconds(),
          ).all()
        ).results,
      );
    const grant = path.match(
      /^\/v1\/requests\/([^/]+)(?:\/(approve|claim|revoke))?$/,
    );
    if (grant) {
      const elsewhere = await federation.requestServer(env, grant[1], me.id);
      if (elsewhere) {
        const from = { id: me.id, handle: me.handle, name: me.name };
        const type = method === "GET" && !grant[2] ? "access.get" : method === "POST" && grant[2] === "claim" ? "access.claim" : method === "POST" && grant[2] === "revoke" ? "access.revoke" : "";
        if (!type) deny(403, "host_owner_required");
        const answer = await federation.send(env, local, elsewhere, type, { from, id: grant[1] }, providerFetch)
          .catch((e) => deny(e?.status === 404 || e?.status === 403 || e?.status === 409 ? e.status : 502, e?.message ?? "server_unreachable"));
        return response(answer);
      }
      const row = await q(
        env,
        "SELECT * FROM connection_requests WHERE id=? AND (owner=? OR guest=?)",
        grant[1],
        me.id,
        me.id,
      ).first<Grant>();
      if (!row) deny(404, "request_not_found");
      const active =
        row.expires > seconds() && (await friends(env, row.owner, row.guest));
      if (method === "GET" && !grant[2])
        return response({ ...row, active: active && row.state === "claimed" });
      if (method === "POST" && grant[2] === "approve") {
        if (row.owner !== me.id) deny(403, "host_owner_required");
        if (!active || row.state !== "pending")
          deny(409, "request_not_pending");
        const asked = perms((await body(request)).permissions),
          requested = new Set(JSON.parse(row.requested) as string[]);
        if (!asked.every((p) => requested.has(p)))
          deny(400, "cannot_expand_requested_permissions");
        const may = await friendSettings(env, row.owner, row.guest);
        // Settings changed since the request leave out what is no longer allowed, rather than
        // making the owner's approval fail.
        const approved = asked.filter((p) => (p !== "keyboard" || may.keyboard) && (p !== "mouse" || may.mouse) && (p !== "browse" || may.browse) && (p !== "mic" || may.mic) && (p !== "cam" || may.cam));
        if (!approved.length) deny(400, "input_not_allowed");
        const changed = await q(
          env,
          "UPDATE connection_requests SET state='approved',approved=? WHERE id=? AND state='pending' AND expires>?",
          JSON.stringify(approved),
          row.id,
          seconds(),
        ).run();
        if (!changed.meta.changes) deny(409, "request_not_pending");
        return response({ state: "approved" });
      }
      if (method === "POST" && grant[2] === "claim") return response(await claimRequest(env, row, me.id, base));
      if (method === "POST" && grant[2] === "revoke") {
        await q(
          env,
          "UPDATE connection_requests SET state='revoked' WHERE id=?",
          row.id,
        ).run();
        return response({ state: "revoked" });
      }
    }
    return response({ error: "not_found" }, 404);
  } catch (error) {
    if (error instanceof ApiError)
      return response({ error: error.message }, error.status);
    return response({ error: "internal_error" }, 500);
  }
}
export async function cleanup(env: Env) {
  const now = seconds();
  await env.DB.batch([
    q(env, "DELETE FROM host_challenges WHERE expires<=?", now),
    q(env, "DELETE FROM device_challenges WHERE expires<=?", now),
    q(env, "DELETE FROM email_tokens WHERE expires<=?", now),
    q(env, "DELETE FROM sign_in_tickets WHERE expires<=?", now),
    q(env, "DELETE FROM oauth_states WHERE expires<=?", now),
    q(env, "DELETE FROM sessions WHERE expires<=?", now),
    q(env, "DELETE FROM device_auth WHERE expires<=?", now),
    q(env, "DELETE FROM rate_limits WHERE expires<=?", now),
    q(env, "DELETE FROM connection_requests WHERE expires<?", now - 86400),
    q(env, "DELETE FROM diagnostics WHERE created<?", now - 30 * 86400),
    ...federation.cleanupStatements(env),
    ...relays.cleanupStatements(env),
  ]);
  await cleanupLinked(env);
}
async function notify(env: Env, touched: Touched) {
  const accounts = new Set([...touched.direct, ...touched.spread]);
  for (const id of touched.spread) for (const other of await related(env, id)) accounts.add(other);
  await poke(env, accounts);
}
export default {
  fetch: async (request: Request, env: Env, ctx: ExecutionContext) => {
    const touched: Touched = { direct: new Set(), spread: new Set() };
    const reply = await handle(request, env, fetch, touched);
    if (reply.status < 400 && (touched.direct.size || touched.spread.size)) ctx.waitUntil(notify(env, touched).catch(() => {}));
    return reply;
  },
  scheduled: (_event: ScheduledController, env: Env, ctx: ExecutionContext) =>
    ctx.waitUntil(cleanup(env)),
};
