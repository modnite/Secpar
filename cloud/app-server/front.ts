/** The one door: the app passes requests in over loopback. */
type Env = { ACCOUNTS: Fetcher; RELAY: Fetcher; KEY: string; PUBLIC_ORIGIN: string };
const RELAY = new Set(["/v1/host", "/v1/phone", "/v1/guest", "/v1/turn"]);
export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    // Another program on this computer could ask too, and say it is anyone.
    if (request.headers.get("x-secpar-key") !== env.KEY) return new Response(null, { status: 403 });
    const url = new URL(request.url);
    const headers = new Headers(request.headers);
    headers.delete("x-secpar-key");
    if (url.pathname === "/hourly") {
      await (env.ACCOUNTS as unknown as { scheduled(o: object): Promise<unknown> }).scheduled({ cron: "0 * * * *" });
      return new Response("ok");
    }
    return (RELAY.has(url.pathname) ? env.RELAY : env.ACCOUNTS).fetch(
      new Request(env.PUBLIC_ORIGIN + url.pathname + url.search, new Request(request, { headers })));
  },
};
