// Community relays: registering, checking in and being handed out.
import { beforeEach, describe, expect, it } from "vitest";
import { createHmac } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { readFileSync, readdirSync } from "node:fs";
import { generateKeyPair, exportJWK } from "jose";
import { handle, hash, type Env } from "../src/index";
import { credential, publicIPv4 } from "../src/relays";

class Statement {
  constructor(readonly db: DatabaseSync, readonly sql: string, readonly values: (string | number | null)[] = []) {}
  bind(...values: (string | number | null)[]) { return new Statement(this.db, this.sql, values); }
  async first() { return this.db.prepare(this.sql).get(...this.values) ?? null; }
  async all() { return { results: this.db.prepare(this.sql).all(...this.values) }; }
  async run() { const r = this.db.prepare(this.sql).run(...this.values); return { success: true, meta: { changes: Number(r.changes) } }; }
}
class Database {
  db = new DatabaseSync(":memory:");
  constructor() {
    const dir = new URL("../migrations/", import.meta.url);
    for (const file of readdirSync(dir).filter((f) => f.endsWith(".sql")).sort()) this.db.exec(readFileSync(new URL(file, dir), "utf8"));
  }
  prepare(sql: string) { return new Statement(this.db, sql); }
  async batch(statements: Statement[]) {
    this.db.exec("BEGIN");
    try { const out = []; for (const s of statements) out.push(await s.run()); this.db.exec("COMMIT"); return out; }
    catch (e) { this.db.exec("ROLLBACK"); throw e; }
  }
}

type Server = { origin: string; db: Database; env: Env };
const servers = new Map<string, Server>();
let down = new Set<string>();
const net = (async (input: RequestInfo | URL, init?: RequestInit) => {
  const request = new Request(input, init);
  const server = servers.get(new URL(request.url).origin);
  if (!server || down.has(server.origin)) throw new TypeError("fetch failed");
  return handle(request, server.env, net);
}) as typeof fetch;

async function server(origin: string, extra: Partial<Env> = {}): Promise<Server> {
  const db = new Database();
  const { privateKey } = await generateKeyPair("ES256", { extractable: true });
  const env = { DB: db as unknown as D1Database, PUBLIC_ORIGIN: origin, GRANT_PRIVATE_JWK: JSON.stringify(await exportJWK(privateKey)), ...extra } as Env;
  const s = { origin, db, env };
  servers.set(origin, s);
  return s;
}
async function person(s: Server, handle: string) {
  const id = crypto.randomUUID(), token = (handle[0] ?? "x").repeat(64).replace(/[^a-f0-9]/g, "e");
  s.db.db.prepare("INSERT INTO accounts(id,github_id,handle,handle_lower,name) VALUES(?,?,?,?,?)").run(id, `t:${id}`, handle, handle.toLowerCase(), handle);
  s.db.db.prepare("INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)").run(await hash(token), id, Math.floor(Date.now() / 1000) + 3600);
  return { id, token };
}
function as(s: Server, token: string, ip = "203.0.113.9", country = "CA") {
  return (path: string, method = "GET", data?: unknown) =>
    handle(new Request(s.origin + path, { method, headers: { authorization: `Bearer ${token}`, "cf-connecting-ip": ip, "cf-ipcountry": country, ...(data === undefined ? {} : { "content-type": "application/json" }) }, body: data === undefined ? undefined : JSON.stringify(data) }), s.env, net);
}
const ice = JSON.stringify({ iceServers: [{ urls: ["turn:turn.example.net:3478?transport=udp"], username: "u", credential: "c" }] });
let s: Server;
let owner: { id: string; token: string }, user: { id: string; token: string };
const id1 = "a".repeat(32), id2 = "b".repeat(32);
beforeEach(async () => {
  servers.clear();
  s = await server("https://a.example", { RELAY: { credentials: async () => ice } } as Partial<Env>);
  owner = await person(s, "alice");
  user = await person(s, "bob");
});

describe("community relays", () => {
  it("only public IPv4 addresses can be relays", () => {
    for (const ip of ["203.0.113.9", "8.8.8.8", "1.1.1.1"]) expect(publicIPv4(ip), ip).toBe(true);
    for (const ip of ["10.0.0.1", "192.168.1.2", "172.16.0.1", "127.0.0.1", "100.64.1.1", "169.254.1.1", "0.1.2.3", "224.0.0.1", "::1", "01.2.3.4", "1.2.3", "", null])
      expect(publicIPv4(ip as string | null), String(ip)).toBe(false);
  });

  it("credentials are the usual shared-secret ones", async () => {
    const want = createHmac("sha1", "k").update("1700000000:secpar").digest("base64");
    expect(await credential("k", "1700000000:secpar")).toBe(want);
  });

  it("a registered relay that checks in is handed out with its own credentials", async () => {
    const put = await as(s, owner.token)(`/v1/me/relays/${id1}`, "PUT", { port: 3478 });
    expect(put.status).toBe(201);
    const { secret, ip } = await put.json() as { secret: string; ip: string };
    expect(ip).toBe("203.0.113.9");
    // Not listed until it says it is up.
    let r = await (await as(s, user.token)("/v1/devices/relay", "POST", {})).json() as { relays: { server: string; username: string; credential: string }[] };
    expect(r.relays).toEqual([]);
    expect((await as(s, owner.token)(`/v1/me/relays/${id1}/beat`, "POST", { active: true })).status).toBe(200);
    r = await (await as(s, user.token)("/v1/devices/relay", "POST", {})).json() as typeof r;
    expect(r.relays).toHaveLength(1);
    const [one] = r.relays;
    expect(one.server).toBe("203.0.113.9:3478");
    expect(one.credential).toBe(createHmac("sha1", secret).update(one.username).digest("base64"));
    expect(Number(one.username.split(":")[0])).toBeGreaterThan(Date.now() / 1000);
    // Re-registering keeps the secret; pausing takes it off the list.
    expect(((await (await as(s, owner.token)(`/v1/me/relays/${id1}`, "PUT", { port: 3478 })).json()) as { secret: string }).secret).toBe(secret);
    await as(s, owner.token)(`/v1/me/relays/${id1}/beat`, "POST", { active: false });
    r = await (await as(s, user.token)("/v1/devices/relay", "POST", {})).json() as typeof r;
    expect(r.relays).toEqual([]);
  });

  it("a relay must be on a public address and belongs to its owner", async () => {
    expect((await as(s, owner.token, "192.168.1.5")(`/v1/me/relays/${id1}`, "PUT", { port: 3478 })).status).toBe(400);
    expect((await as(s, owner.token)(`/v1/me/relays/${id1}`, "PUT", { port: 80 })).status).toBe(400);
    expect((await as(s, owner.token)(`/v1/me/relays/../x`, "PUT", { port: 3478 })).status).toBe(404);
    await as(s, owner.token)(`/v1/me/relays/${id1}`, "PUT", { port: 3478 });
    expect((await as(s, user.token)(`/v1/me/relays/${id1}`, "PUT", { port: 3478 })).status).toBe(404);
    expect((await as(s, user.token)(`/v1/me/relays/${id1}/beat`, "POST", { active: true })).status).toBe(404);
    expect((await as(s, user.token)(`/v1/me/relays/${id1}`, "DELETE")).status).toBe(404);
    expect(s.db.db.prepare("SELECT COUNT(*) AS n FROM relays").get()).toEqual({ n: 1 });
    expect((await as(s, owner.token)(`/v1/me/relays/${id1}`, "DELETE")).status).toBe(204);
    expect(s.db.db.prepare("SELECT COUNT(*) AS n FROM relays").get()).toEqual({ n: 0 });
  });

  it("an account has at most three relays, and the operator can turn them off", async () => {
    for (const id of ["1", "2", "3"].map((c) => c.repeat(32))) expect((await as(s, owner.token)(`/v1/me/relays/${id}`, "PUT", { port: 3478 })).status).toBe(201);
    expect((await as(s, owner.token)(`/v1/me/relays/${id2}`, "PUT", { port: 3478 })).status).toBe(409);
    await as(s, owner.token)(`/v1/me/relays/${"1".repeat(32)}/beat`, "POST", { active: true });
    s.env.COMMUNITY_RELAYS = "off";
    const r = await (await as(s, user.token)("/v1/devices/relay", "POST", {})).json() as { relays: unknown[] };
    expect(r.relays).toEqual([]);
    expect((await as(s, owner.token)(`/v1/me/relays/${id2}`, "PUT", { port: 3478 })).status).toBe(403);
  });

  it("the asker's country comes first", async () => {
    await as(s, owner.token, "198.51.100.1", "DE")(`/v1/me/relays/${id1}`, "PUT", { port: 3478 });
    await as(s, owner.token, "198.51.100.1", "DE")(`/v1/me/relays/${id1}/beat`, "POST", { active: true });
    await as(s, owner.token, "203.0.113.9", "CA")(`/v1/me/relays/${id2}`, "PUT", { port: 3479 });
    await as(s, owner.token, "203.0.113.9", "CA")(`/v1/me/relays/${id2}/beat`, "POST", { active: true });
    for (const [country, first] of [["CA", "203.0.113.9:3479"], ["DE", "198.51.100.1:3478"]]) {
      const r = await (await as(s, user.token, "192.0.2.1", country)("/v1/devices/relay", "POST", {})).json() as { relays: { server: string }[] };
      expect(r.relays[0].server).toBe(first);
    }
  });
});

describe("a computer's built-in relay", () => {
  it("registers with the computer's link and is listed for others", async () => {
    const computer = crypto.randomUUID(), token = "h1_" + "c".repeat(64);
    s.db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(computer, owner.id, "Den PC", "windows", 1);
    s.db.db.prepare("INSERT INTO host_keys(computer,thumbprint,certificate_fp,credential_hash,last_seen) VALUES(?,?,?,?,?)").run(computer, "t", "ab".repeat(32), await hash(token), 1);
    const host = (path: string, method: string, data?: unknown) => handle(new Request(s.origin + path, { method, headers: { authorization: `Bearer ${token}`, "cf-connecting-ip": "203.0.113.50", "content-type": "application/json" }, body: data === undefined ? undefined : JSON.stringify(data) }), s.env, net);
    const put = await host("/v1/host/relay", "PUT", { port: 3478 });
    expect(put.status).toBe(201);
    expect(((await put.json()) as { id: string }).id).toBe(computer.replace(/-/g, ""));
    expect((await host("/v1/host/relay/beat", "POST", { active: true })).status).toBe(200);
    const listed = await (await host("/v1/host/relays", "GET")).json() as { relays: { server: string }[] };
    expect(listed.relays.map((r) => r.server)).toEqual(["203.0.113.50:3478"]);
    const gone = await host("/v1/host/relay", "DELETE");
    expect(gone.status).toBe(200);
    expect(s.db.db.prepare("SELECT COUNT(*) AS n FROM relays").get()).toEqual({ n: 0 });
  });
});
