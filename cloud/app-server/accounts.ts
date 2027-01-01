/** The account service as it is, with the app's own database. */
import service, { type Env } from "../accounts/src/index";
import { Events as Channel } from "../accounts/src/events";
import { database } from "./db";
export { Database } from "./db";

/** The live channel, which can also say whether anyone is on it. */
export class Events extends Channel {
  async fetch(request: Request): Promise<Response> {
    return new URL(request.url).pathname === "/open" ? Response.json(this.state.getWebSockets().length) : super.fetch(request);
  }
}

type Own = Env & { DATABASE: DurableObjectNamespace; EVENTS: DurableObjectNamespace };
/** Accounts whose live channel was opened since the start. */
const seen = new Set<string>();
/** What a stream goes through when no direct path works. The app brings it (front.ts). */
let turn = "!503";
const own = (env: Own): Env => ({
  ...env, DB: database(env.DATABASE),
  RELAY: { credentials: async () => turn },
});

async function summary(env: Own) {
  const row = await database(env.DATABASE).prepare("SELECT COUNT(*) AS n FROM password_accounts").first<{ n: number }>();
  let online = 0;
  for (const account of seen) {
    if (await (await env.EVENTS.get(env.EVENTS.idFromName(account)).fetch("http://inside/open")).json()) online++;
    else seen.delete(account);
  }
  return { accounts: row?.n ?? 0, online };
}

export default {
  async fetch(request: Request, env: Own, ctx: ExecutionContext) {
    const url = new URL(request.url);
    // Only front.ts can ask for this name: everything else comes in as PUBLIC_ORIGIN.
    if (url.hostname === "inside") {
      if (url.pathname === "/turn") { turn = await request.text(); return new Response("ok"); }
      if (url.pathname === "/hourly") { await service.scheduled({} as ScheduledController, own(env), ctx); return new Response("ok"); }
      return Response.json(await summary(env));
    }
    const answer = await service.fetch(request, own(env), ctx);
    if (answer.status === 101 && url.pathname === "/v1/events") {
      const account = await owner(request, env);
      if (account) seen.add(account);
    }
    return answer;
  },
};

/** Whose session this is. The service has already let it in. */
async function owner(request: Request, env: Own): Promise<string | null> {
  const token = request.headers.get("authorization")?.replace(/^Bearer /, "") ?? "";
  const hash = [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(token)))].map((b) => b.toString(16).padStart(2, "0")).join("");
  return (await database(env.DATABASE).prepare("SELECT user_id FROM sessions WHERE hash=?").bind(hash).first<{ user_id: string }>())?.user_id ?? null;
}
