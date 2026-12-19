// Linked devices: every app signed in to the account, with what it paired with and a short
// history, like a messaging app's "Linked devices". Removing one signs it out and makes every
// computer of the account forget the pairings it made (they hear it at their next heartbeat).

export interface LinkedEnv { DB: D1Database }
interface Helpers {
  fail(status: number, code: string): never;
  hash(value: string): Promise<string>;
  limit(request: Request, env: unknown, operation: string, maximum: number): Promise<void>;
}
type Me = { id: string };

const now = () => Math.floor(Date.now() / 1000);
const q = (env: LinkedEnv, sql: string, ...args: (string | number)[]) => env.DB.prepare(sql).bind(...args);
const json = (data: unknown, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json", "cache-control": "no-store", "x-content-type-options": "nosniff" } });

/** How long a removed pairing is still sent to computers, and how long history is kept. */
export const REMOVED_SECONDS = 30 * 86400;
const HISTORY_SECONDS = 90 * 86400;
const PLATFORMS = ["windows", "linux", "macos", "android"];

/** A device name the app sent, as plain short text, or "". */
export function deviceName(value: unknown): string {
  return typeof value === "string" ? value.replaceAll(/[\u0000-\u001f\u007f]/g, "").trim().slice(0, 60) : "";
}
export function platformOf(value: unknown): string {
  return typeof value === "string" && PLATFORMS.includes(value) ? value : "";
}

/** A history line for one session, by its token hash. */
export function historyBySession(env: LinkedEnv, sessionHash: string, event: string, computer = "") {
  return q(env, "INSERT INTO device_history(user_id,session,device,platform,event,computer,at) SELECT user_id,id,device,platform,?,?,? FROM sessions WHERE hash=? AND id IS NOT NULL AND device<>''", event, computer, now(), sessionHash);
}

/** Statements that end one session for good: history, its pairings revoked, then the session. */
export function endSession(env: LinkedEnv, sessionHash: string, event: "removed" | "signed_out") {
  return [
    historyBySession(env, sessionHash, event),
    q(env, "UPDATE session_pairings SET removed=? WHERE removed=0 AND session=(SELECT id FROM sessions WHERE hash=?)", now(), sessionHash),
    q(env, "DELETE FROM owner_pairings WHERE requester_hash=?", sessionHash),
    q(env, "DELETE FROM sessions WHERE hash=?", sessionHash),
  ];
}

/** History lines for every session of an account, before they all end (sign out everywhere, reset). */
export function historyForAll(env: LinkedEnv, userClause: string, ...args: (string | number)[]) {
  return q(env, `INSERT INTO device_history(user_id,session,device,platform,event,computer,at) SELECT user_id,id,device,platform,'signed_out','',${now()} FROM sessions WHERE id IS NOT NULL AND device<>'' AND user_id IN (${userClause})`, ...args);
}

/** Marks this session used now, at most every five minutes. Also gives an older session its id and name. */
export async function touch(env: LinkedEnv, sessionHash: string, device = "", platform = ""): Promise<void> {
  // A session started some other way gets its id here (one UPDATE, only while it has none).
  await q(env, "UPDATE sessions SET id=lower(hex(randomblob(16))),created=CASE WHEN created=0 THEN ? ELSE created END WHERE hash=? AND id IS NULL", now(), sessionHash).run();
  // Apps name themselves on every call, so sessions from before names, and renamed computers, catch up.
  if (device) await q(env, "UPDATE sessions SET device=? WHERE hash=? AND device<>?", device, sessionHash, device).run();
  if (platform) await q(env, "UPDATE sessions SET platform=? WHERE hash=? AND platform<>?", platform, sessionHash, platform).run();
  await q(env, "UPDATE sessions SET last_seen=? WHERE hash=? AND last_seen<?", now(), sessionHash, now() - 300).run();
}

/** A finished owner pairing: remembered against the session, and a history line. */
export async function rememberPairing(env: LinkedEnv, pairing: string, sessionHash: string, owner: string, computer: string): Promise<void> {
  const name = (await q(env, "SELECT name FROM computers WHERE id=?", computer).first<{ name: string }>())?.name ?? "";
  await env.DB.batch([
    q(env, "INSERT OR IGNORE INTO session_pairings(pairing,session,owner,computer,created) SELECT ?,id,?,?,? FROM sessions WHERE hash=? AND id IS NOT NULL", pairing, owner, computer, now(), sessionHash),
    historyBySession(env, sessionHash, "paired", name),
  ]);
}

/** What one computer must forget: pairings removed in the last 30 days, and for devices it paired
 * before pairings were tracked, the names of devices the owner removed. */
export async function removedFor(env: LinkedEnv, computer: string, owner: string): Promise<{ pairings: string[]; names: string[] }> {
  const since = now() - REMOVED_SECONDS;
  const pairings = await q(env, "SELECT pairing FROM session_pairings WHERE computer=? AND removed>? ORDER BY removed DESC LIMIT 200", computer, since).all<{ pairing: string }>();
  const names = await q(env, "SELECT DISTINCT device FROM device_history WHERE user_id=? AND event='removed' AND device<>'' AND at>? ORDER BY at DESC LIMIT 50", owner, since).all<{ device: string }>();
  // An Android app signs in as "Secpar Android (Pixel 8)" but pairs with a computer as "Pixel 8".
  const all = names.results.flatMap((r) => { const m = /^Secpar Android \((.+)\)$/.exec(r.device); return m ? [r.device, m[1]] : [r.device]; });
  return { pairings: pairings.results.map((r) => r.pairing), names: [...new Set(all)] };
}

const UUID = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/;
/** A computer's owner pressed Remove on one of the owner's devices in that computer's own list.
 * The device is signed out of the account too, so it can't pair itself again, and every other
 * computer forgets it. Found by the pairing it made, or for older pairings by its name. */
export async function removeFromHost(env: LinkedEnv, owner: string, pairing: unknown, name: unknown): Promise<number> {
  let hashes: { hash: string }[] = [];
  if (typeof pairing === "string" && UUID.test(pairing))
    hashes = (await q(env, "SELECT s.hash FROM session_pairings p JOIN sessions s ON s.id=p.session WHERE p.pairing=? AND p.owner=? AND s.user_id=?", pairing, owner, owner).all<{ hash: string }>()).results;
  const device = deviceName(name);
  if (!hashes.length && device)
    hashes = (await q(env, "SELECT hash FROM sessions WHERE user_id=? AND device<>'' AND (lower(device)=lower(?) OR lower(device)=lower('Secpar Android ('||?||')'))", owner, device, device).all<{ hash: string }>()).results;
  for (const { hash } of hashes.slice(0, 8)) await env.DB.batch(endSession(env, hash, "removed"));
  return Math.min(hashes.length, 8);
}

/** The owner removes a computer of theirs for good. Its record goes, with what hangs off it, and the
 * app signed in under the computer's name (the same machine) is signed out, never the caller's own.
 * Answers null when the computer isn't the owner's. */
export async function removeComputer(env: LinkedEnv, owner: string, computer: string, mine: string): Promise<{ signedOut: number } | null> {
  const row = await q(env, "SELECT name FROM computers WHERE id=? AND owner=?", computer, owner).first<{ name: string }>();
  if (!row) return null;
  // Another computer of the owner under the same name (a reinstall) may be the one signed in: leave it.
  const twin = await q(env, "SELECT 1 FROM computers WHERE owner=? AND id<>? AND lower(name)=lower(?)", owner, computer, row.name).first();
  const sessions = twin ? [] : (await q(env, "SELECT hash FROM sessions WHERE user_id=? AND device<>'' AND lower(device)=lower(?) AND hash<>?", owner, row.name, mine).all<{ hash: string }>()).results.slice(0, 8);
  for (const { hash } of sessions) await env.DB.batch(endSession(env, hash, "removed"));
  await env.DB.batch([
    q(env, "UPDATE session_pairings SET removed=? WHERE computer=? AND removed=0", now(), computer),
    q(env, "DELETE FROM connection_requests WHERE computer=?", computer),
    q(env, "DELETE FROM owner_pairings WHERE computer=?", computer),
    q(env, "DELETE FROM host_keys WHERE computer=?", computer),
    q(env, "DELETE FROM computers WHERE id=? AND owner=?", computer, owner),
  ]);
  return { signedOut: sessions.length };
}

export async function linkedRoutes(request: Request, env: LinkedEnv, me: Me, api: Helpers): Promise<Response | null> {
  const path = new URL(request.url).pathname, method = request.method;
  if (!path.startsWith("/v1/me/devices")) return null;
  const token = request.headers.get("authorization")?.match(/^Bearer ([a-f0-9]{64})$/)?.[1];
  if (!token) api.fail(401, "sign_in_required");
  const mine = await api.hash(token);

  if (path === "/v1/me/devices" && method === "GET") {
    const sessions = await q(env, "SELECT id,hash,device,platform,created,last_seen FROM sessions WHERE user_id=? AND expires>? AND id IS NOT NULL ORDER BY (hash=?) DESC,last_seen DESC,created DESC", me.id, now(), mine)
      .all<{ id: string; hash: string; device: string; platform: string; created: number; last_seen: number }>();
    const pairs = await q(env, "SELECT p.session,p.computer,COALESCE(c.name,'') AS name,MAX(p.created) AS at FROM session_pairings p LEFT JOIN computers c ON c.id=p.computer WHERE p.owner=? AND p.removed=0 GROUP BY p.session,p.computer ORDER BY at DESC", me.id)
      .all<{ session: string; computer: string; name: string; at: number }>();
    const history = await q(env, "SELECT device,platform,event,computer,at FROM device_history WHERE user_id=? AND device<>'' AND at>? ORDER BY at DESC,id DESC LIMIT 50", me.id, now() - HISTORY_SECONDS)
      .all<{ device: string; platform: string; event: string; computer: string; at: number }>();
    return json({
      devices: sessions.results.map((s) => ({
        id: s.id, name: s.device, platform: s.platform, created: s.created, last_seen: s.hash === mine ? now() : s.last_seen, current: s.hash === mine,
        computers: pairs.results.filter((p) => p.session === s.id).map((p) => ({ id: p.computer, name: p.name, paired_at: p.at })),
      })),
      history: history.results,
    });
  }

  const one = path.match(/^\/v1\/me\/devices\/([a-f0-9]{32})$/);
  if (one && method === "DELETE") {
    await api.limit(request, env, "remove_device", 30);
    const row = await q(env, "SELECT hash FROM sessions WHERE id=? AND user_id=?", one[1], me.id).first<{ hash: string }>();
    if (!row) api.fail(404, "device_not_found");
    // This device signs out with the normal sign out, which also unpairs it.
    if (row.hash === mine) api.fail(409, "use_sign_out");
    await env.DB.batch(endSession(env, row.hash, "removed"));
    return json({ removed: true });
  }
  return null;
}

export async function cleanupLinked(env: LinkedEnv): Promise<void> {
  await env.DB.batch([
    q(env, "DELETE FROM device_history WHERE at<?", now() - HISTORY_SECONDS),
    q(env, "DELETE FROM session_pairings WHERE removed>0 AND removed<?", now() - REMOVED_SECONDS),
  ]);
}
