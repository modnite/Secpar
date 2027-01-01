/** The one door: the app passes requests in over loopback. */
type Env = { ACCOUNTS: Fetcher; KEY: string; PUBLIC_ORIGIN: string };
export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    // Another program on this computer could ask too, and say it is anyone.
    if (request.headers.get("x-secpar-key") !== env.KEY) return new Response(null, { status: 403 });
    const url = new URL(request.url);
    const headers = new Headers(request.headers);
    headers.delete("x-secpar-key");
    // The app's own questions, which it never passes in from outside.
    if (headers.get("x-secpar-inside") === "1") return env.ACCOUNTS.fetch(new Request("http://inside" + url.pathname, request));
    return env.ACCOUNTS.fetch(new Request(env.PUBLIC_ORIGIN + url.pathname + url.search, new Request(request, { headers })));
  },
};
