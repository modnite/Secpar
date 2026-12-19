// Community relays: people who turn on "Relay for others" lend their spare upload to forward
// other people's streams when a direct connection fails. A relay only ever sees encrypted
// packets. This service keeps the list, gives each relay a secret, and hands signed-in devices
// short-lived credentials for a few relays near them; the apps ping those and use the closest.
// docs/community-relays.md.
import type { Helpers } from "./ownership";

interface Environment {
  DB: D1Database;
  /** "off" hides community relays and refuses new ones. */
  COMMUNITY_RELAYS?: string;
}
interface Owner { id: string }
type Row = { id: string; owner: string; ip: string; port: number; country: string; secret: string };

/** A relay that hasn't checked in for this long is left out. */
const FRESH = 180;
/** Credentials last a long stream; the relay checks the expiry in the user name. */
const VALID = 8 * 3600;
const PER_ACCOUNT = 3;
const LISTED = 6;
const ID = /^[a-f0-9]{32}$/;

const q = (env: Environment, sql: string, ...args: (string | number)[]) => env.DB.prepare(sql).bind(...args);
const now = () => Math.floor(Date.now() / 1000);
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "cache-control": "no-store" } });

export const enabled = (env: Environment) => env.COMMUNITY_RELAYS !== "off";

/** A public IPv4 address: relays must be reachable from anywhere and never point into a LAN. */
export function publicIPv4(ip: string | null): ip is string {
  const m = ip?.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (!m) return false;
  const [a, b] = [Number(m[1]), Number(m[2])];
  if (m.slice(1).some((p) => Number(p) > 255 || String(Number(p)) !== p)) return false;
  return !(a === 0 || a === 10 || a === 127 || a >= 224 || (a === 100 && b >= 64 && b < 128) || (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b < 32) || (a === 192 && b === 168) || (a === 192 && b === 0) || (a === 198 && (b === 18 || b === 19)));
}

function hex(bytes: Uint8Array) {
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** The shared-secret TURN credential: user `<expiry>:secpar`, password base64(HMAC-SHA1(secret, user)). */
export async function credential(secret: string, user: string): Promise<string> {
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-1" }, false, ["sign"]);
  const tag = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(user)));
  return btoa(String.fromCharCode(...tag));
}

/** Up to six working relays, the asker's country first, each with its own credentials. */
export async function nearby(env: Environment, request: Request): Promise<{ server: string; username: string; credential: string }[]> {
  if (!enabled(env)) return [];
  const country = request.headers.get("cf-ipcountry") ?? "";
  const rows = await q(env, "SELECT * FROM relays WHERE active=1 AND seen>? ORDER BY (country=?) DESC, RANDOM() LIMIT ?", now() - FRESH, country, LISTED).all<Row>();
  const username = `${now() + VALID}:secpar`;
  return Promise.all(rows.results.map(async (r) => ({ server: `${r.ip}:${r.port}`, username, credential: await credential(r.secret, username) })));
}

/** A relay owner's own routes: register (or re-register) a relay, check in, remove it. */
export async function relayRoutes(request: Request, env: Environment, me: Owner, api: Helpers): Promise<Response | null> {
  const { pathname: path } = new URL(request.url);
  const m = path.match(/^\/v1\/me\/relays\/([^/]+)(\/beat)?$/);
  if (!m) return null;
  if (!ID.test(m[1])) api.fail(404, "relay_not_found");
  return act(request, env, me.id, m[1], !!m[2], api);
}

/** The same for a linked computer's built-in relay ("Relay for others" in its Host settings):
 * `/v1/host/relay` and `/v1/host/relay/beat`, one relay per computer, owned by its owner. */
export async function hostRelayRoutes(request: Request, env: Environment, machine: { computer: string; owner: string }, api: Helpers): Promise<Response | null> {
  const { pathname: path } = new URL(request.url);
  const m = path.match(/^\/v1\/host\/relay(\/beat)?$/);
  if (!m) return null;
  const answer = await act(request, env, machine.owner, machine.computer.replace(/-/g, ""), !!m[1], api);
  // Hosts read JSON from every call.
  return answer.status === 204 ? json({ removed: true }) : answer;
}

async function act(request: Request, env: Environment, owner: string, id: string, beat: boolean, api: Helpers): Promise<Response> {
  const method = request.method;
  const mine = await q(env, "SELECT * FROM relays WHERE id=?", id).first<Row>();
  if (mine && mine.owner !== owner) api.fail(404, "relay_not_found");
  if (method === "DELETE" && !beat) {
    await q(env, "DELETE FROM relays WHERE id=? AND owner=?", id, owner).run();
    return new Response(null, { status: 204 });
  }
  if (!enabled(env)) api.fail(403, "community_relays_off");
  await api.limit(request, env, "relay_beat", 30);
  // The relay is wherever the request came from, so nobody can list someone else's address.
  const ip = request.headers.get("cf-connecting-ip");
  if (!publicIPv4(ip)) api.fail(400, "relay_needs_public_ipv4");
  const body = await api.body(request);
  const country = (request.headers.get("cf-ipcountry") ?? "").slice(0, 2);
  if (method === "PUT" && !beat) {
    const port = body.port;
    if (typeof port !== "number" || !Number.isInteger(port) || port < 1024 || port > 65535) api.fail(400, "invalid_port");
    if (!mine) {
      const count = await q(env, "SELECT COUNT(*) AS n FROM relays WHERE owner=?", owner).first<{ n: number }>();
      if ((count?.n ?? 0) >= PER_ACCOUNT) api.fail(409, "too_many_relays");
      const secret = hex(crypto.getRandomValues(new Uint8Array(32)));
      await q(env, "INSERT INTO relays(id,owner,ip,port,country,secret,active,created,seen) VALUES(?,?,?,?,?,?,0,?,?)", id, owner, ip, port, country, secret, now(), now()).run();
      return json({ id, ip, port, secret }, 201);
    }
    await q(env, "UPDATE relays SET ip=?,port=?,country=?,seen=? WHERE id=?", ip, port, country, now(), id).run();
    return json({ id, ip, port, secret: mine.secret });
  }
  if (method === "POST" && beat) {
    if (!mine) api.fail(404, "relay_not_found");
    if (typeof body.active !== "boolean") api.fail(400, "invalid_relay_state");
    await q(env, "UPDATE relays SET ip=?,country=?,active=?,seen=? WHERE id=?", ip, country, body.active ? 1 : 0, now(), id).run();
    // A changed address means the relay must re-register; it compares this.
    return json({ ip });
  }
  return api.fail(405, "method_not_allowed");
}

/** Relays that stopped checking in a day ago are forgotten. */
export const cleanupStatements = (env: Environment) => [q(env, "DELETE FROM relays WHERE seen<?", now() - 86400)];
