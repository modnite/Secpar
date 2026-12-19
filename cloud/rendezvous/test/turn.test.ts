import { afterEach, describe, expect, it, vi } from "vitest";
import { forgetTurn, turnCredentials } from "../src/turn";

const key = { TURN_KEY_ID: "id", TURN_KEY_TOKEN: "token" };
const good = JSON.stringify({ iceServers: [{ urls: ["turn:turn.example.com:3478?transport=udp"], username: "u", credential: "c" }] });

afterEach(() => { vi.unstubAllGlobals(); forgetTurn(); });

describe("TURN credentials", () => {
  it("tries again when the TURN service drops the connection", async () => {
    const fetch = vi.fn()
      .mockRejectedValueOnce(new Error("Network connection lost"))
      .mockResolvedValueOnce(new Response(good));
    vi.stubGlobal("fetch", fetch);
    const r = await turnCredentials(key);
    expect(r.status).toBe(200);
    expect(await r.text()).toBe(good);
    expect(fetch).toHaveBeenCalledTimes(2);
  });
  it("hands out a recent answer again, and an older one when the service is down", async () => {
    let clock = 0;
    const fetch = vi.fn().mockResolvedValueOnce(new Response(good)).mockRejectedValue(new Error("down"));
    vi.stubGlobal("fetch", fetch);
    expect((await turnCredentials(key, () => clock)).status).toBe(200);
    clock = 5 * 60_000;
    expect(await (await turnCredentials(key, () => clock)).text()).toBe(good);
    expect(fetch).toHaveBeenCalledTimes(1);
    clock = 60 * 60_000;
    expect(await (await turnCredentials(key, () => clock)).text()).toBe(good);
    clock = 5 * 3600_000;
    expect((await turnCredentials(key, () => clock)).status).toBe(502);
  });
  it("does not retry a refused key", async () => {
    const fetch = vi.fn().mockResolvedValue(new Response("no", { status: 401 }));
    vi.stubGlobal("fetch", fetch);
    expect((await turnCredentials(key)).status).toBe(502);
    expect(fetch).toHaveBeenCalledTimes(1);
  });
  it("says so when no key is set", async () => {
    expect((await turnCredentials({})).status).toBe(503);
  });
});

describe("self-hosted TURN with a shared secret", () => {
  it("signs the expiry with HMAC-SHA1 the way coturn checks it", async () => {
    const { sharedSecretCredentials } = await import("../src/turn");
    const text = await sharedSecretCredentials("secret", "turn:relay.example.com:3478?transport=udp, turns:relay.example.com:5349?transport=tcp junk", () => 1_800_000_000_000);
    const server = JSON.parse(text).iceServers[0];
    expect(server.username).toBe(`${1_800_000_000 + 6 * 3600}:secpar`);
    expect(server.urls).toEqual(["turn:relay.example.com:3478?transport=udp", "turns:relay.example.com:5349?transport=tcp"]);
    const { createHmac } = await import("node:crypto");
    expect(server.credential).toBe(createHmac("sha1", "secret").update(server.username).digest("base64"));
  });
  it("is used instead of the Cloudflare key when set", async () => {
    const r = await turnCredentials({ TURN_SECRET: "s", TURN_URLS: "turn:a.example:3478?transport=udp" });
    expect(r.status).toBe(200);
    expect(JSON.parse(await r.text()).iceServers[0].urls).toEqual(["turn:a.example:3478?transport=udp"]);
  });
});
