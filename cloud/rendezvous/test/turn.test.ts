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
