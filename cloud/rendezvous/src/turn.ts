// TURN credentials for hosts, phones and friends, from the TURN key this service holds.

export interface TurnKey {
  TURN_KEY_ID?: string;
  TURN_KEY_TOKEN?: string;
  /** A self-hosted TURN server (coturn with `use-auth-secret`): its shared secret, and its
   * URLs separated by spaces or commas, such as `turn:relay.example.com:3478?transport=udp`. */
  TURN_SECRET?: string;
  TURN_URLS?: string;
}

/** Credentials for a TURN server that checks them with a shared secret (the "TURN REST API"
 * scheme coturn uses): the user name is the expiry time, the password HMAC-SHA1 of it. */
export async function sharedSecretCredentials(secret: string, urls: string, clock: () => number = Date.now): Promise<string> {
  const username = `${Math.floor(clock() / 1000) + TURN_TTL_SECONDS}:secpar`;
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-1" }, false, ["sign"]);
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(username)));
  const credential = btoa(String.fromCharCode(...mac));
  const list = urls.split(/[\s,]+/).filter((u) => /^turns?:/.test(u));
  return JSON.stringify({ iceServers: [{ urls: list, username, credential }] });
}

/** The last good answer from the TURN service. Credentials are issued for 6 hours, so one answer
 * is handed out again for a few minutes, and kept as a fallback for a few hours while the TURN
 * service doesn't answer. One slow call there used to leave a friend joining with no relay. */
let lastTurn: { text: string; at: number } | null = null;
const TURN_TTL_SECONDS = 6 * 3600;
const TURN_FRESH_MS = 10 * 60_000;
const TURN_FALLBACK_MS = 4 * 3600_000;
const TURN_ATTEMPTS = 3;
const TURN_TIMEOUT_MS = 4000;

/** Test hook: forget the remembered answer. */
export function forgetTurn(): void { lastTurn = null; }

/** One answer from the TURN service: the JSON text, "!502" when it refuses this key for good,
 * or null when it failed in a way worth another try (timeout, lost connection, 5xx, 429). */
async function askTurn(id: string, token: string): Promise<string | null> {
  try {
    const r = await fetch(`https://rtc.live.cloudflare.com/v1/turn/keys/${id}/credentials/generate-ice-servers`, {
      method: "POST",
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: JSON.stringify({ ttl: TURN_TTL_SECONDS }),
      signal: AbortSignal.timeout(TURN_TIMEOUT_MS),
    });
    if (r.ok) {
      const text = await r.text();
      JSON.parse(text);
      return text;
    }
    if (r.status >= 500 || r.status === 429) return null;
    return "!502";
  } catch {
    return null;
  }
}

/** Relay credentials from the TURN key this service holds, or why not. */
export async function turnCredentials(env: TurnKey, clock: () => number = Date.now): Promise<Response> {
  const ok = (text: string) => new Response(text, { headers: { "Content-Type": "application/json" } });
  if (env.TURN_SECRET && env.TURN_URLS) return ok(await sharedSecretCredentials(env.TURN_SECRET, env.TURN_URLS, clock));
  const { TURN_KEY_ID: id, TURN_KEY_TOKEN: token } = env;
  if (!id || !token) return new Response("relay not configured", { status: 503 });
  if (lastTurn && clock() - lastTurn.at < TURN_FRESH_MS) return ok(lastTurn.text);
  for (let attempt = 0; attempt < TURN_ATTEMPTS; attempt++) {
    if (attempt > 0) await new Promise((done) => setTimeout(done, 250 * attempt));
    const answer = await askTurn(id, token);
    if (answer === null) continue;
    if (answer.startsWith("!")) break;
    lastTurn = { text: answer, at: clock() };
    return ok(answer);
  }
  if (lastTurn && clock() - lastTurn.at < TURN_FALLBACK_MS) return ok(lastTurn.text);
  return new Response("relay error", { status: 502 });
}
