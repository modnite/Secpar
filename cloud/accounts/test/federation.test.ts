// Two Secpar servers in one process, talking to each other through a fetch that routes by origin.
import { beforeEach, describe, expect, it } from "vitest";
import { DatabaseSync } from "node:sqlite";
import { readFileSync, readdirSync } from "node:fs";
import { generateKeyPair, exportJWK, decodeJwt } from "jose";
import { handle, hash, type Env } from "../src/index";
import { remoteName, serverOrigin } from "../src/federation";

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
function as(s: Server, token: string) {
  return (path: string, method = "GET", data?: unknown) =>
    handle(new Request(s.origin + path, { method, headers: { authorization: `Bearer ${token}`, ...(data === undefined ? {} : { "content-type": "application/json" }) }, body: data === undefined ? undefined : JSON.stringify(data) }), s.env, net);
}
async function sharingComputer(s: Server, owner: string) {
  const id = crypto.randomUUID();
  s.db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(id, owner, "Den PC", "windows", 1);
  s.db.db.prepare("INSERT INTO host_keys(computer,thumbprint,certificate_fp,credential_hash,last_seen,sharing,pc,relay) VALUES(?,?,?,?,?,1,?,?)")
    .run(id, `thumb-${id}`, "ab".repeat(32), `cred-${id}`, Math.floor(Date.now() / 1000), "00000000-0000-4000-8000-0000000000c1", s.origin);
  return id;
}

let a: Server, b: Server;
let alice: { id: string; token: string }, bob: { id: string; token: string };
beforeEach(async () => {
  servers.clear();
  down = new Set();
  a = await server("https://a.example");
  b = await server("https://b.example");
  alice = await person(a, "alice");
  bob = await person(b, "bob");
});

describe("federation", () => {
  it("reads user@server names", () => {
    expect(remoteName("bob@b.example", "https://a.example")).toEqual({ name: "bob", origin: "https://b.example" });
    expect(remoteName("bob@a.example", "https://a.example")).toBeNull();
    expect(remoteName("bob", "https://a.example")).toBeNull();
    expect(remoteName("b/ob@b.example", "https://a.example")).toBeNull();
    expect(serverOrigin("192.168.1.5:8787")).toBe("http://192.168.1.5:8787");
    expect(serverOrigin("evil/path")).toBeNull();
  });

  it("makes friends across servers, lists the friend's computer and gets a grant signed by its server", async () => {
    const asAlice = as(a, alice.token), asBob = as(b, bob.token);
    expect((await asAlice("/v1/friends/by-username/bob%40b.example", "PUT")).status).toBe(202);
    // Bob sees the request from alice@a.example and accepts it.
    const incoming = (await (await asBob("/v1/friends")).json()) as { id: string; handle: string; state: string }[];
    expect(incoming.map((f) => [f.handle, f.state])).toEqual([["alice@a.example", "pending"]]);
    expect((await asBob(`/v1/friends/${incoming[0].id}/accept`, "POST")).status).toBe(200);
    const mine = (await (await asAlice("/v1/friends")).json()) as { handle: string; state: string }[];
    expect(mine.map((f) => [f.handle, f.state])).toEqual([["bob@b.example", "accepted"]]);

    const pc = await sharingComputer(b, bob.id);
    const computers = (await (await asAlice("/v1/friend-computers")).json()) as { id: string; owner_handle: string }[];
    expect(computers.map((c) => [c.id, c.owner_handle])).toEqual([[pc, "bob@b.example"]]);

    const asked = await asAlice("/v1/requests", "POST", { computer: pc, permissions: ["view", "keyboard"] });
    expect(asked.status).toBe(201);
    const { id, state, permissions } = (await asked.json()) as { id: string; state: string; permissions: string[] };
    expect([state, permissions]).toEqual(["pending", ["view"]]);
    // Bob approves on his own server, as for any friend.
    expect((await asBob(`/v1/requests/${id}/approve`, "POST", { permissions: ["view"] })).status).toBe(200);
    expect(((await (await asAlice(`/v1/requests/${id}`)).json()) as { state: string }).state).toBe("approved");
    const claim = (await (await asAlice(`/v1/requests/${id}/claim`, "POST")).json()) as { grant: string; host: { relay: string } };
    const grant = decodeJwt(claim.grant);
    // The computer's own server signs it, for bob's stand-in for alice there.
    expect(grant.iss).toBe("https://b.example");
    expect(grant.aud).toBe(pc);
    expect(claim.host.relay).toBe("https://b.example");
  });

  it("refuses a forged or replayed server call and unknown people", async () => {
    const forged = await handle(new Request("https://b.example/v1/federation", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ token: "e30.e30.sig" }) }), b.env, net);
    expect(forged.status).toBe(403);
    expect((await as(a, alice.token)("/v1/friends/by-username/nobody%40b.example", "PUT")).status).toBe(404);
  });

  it("a server that is off or blocked can't be reached, and removing a friend tells their server", async () => {
    servers.delete(b.origin);
    b = await server("https://b.example", { FEDERATION_BLOCK: "a.example" });
    bob = await person(b, "bob");
    expect((await as(a, alice.token)("/v1/friends/by-username/bob%40b.example", "PUT")).status).toBe(403);

    b.env.FEDERATION_BLOCK = "";
    expect((await as(a, alice.token)("/v1/friends/by-username/bob%40b.example", "PUT")).status).toBe(202);
    const [request] = (await (await as(b, bob.token)("/v1/friends")).json()) as { id: string }[];
    await as(b, bob.token)(`/v1/friends/${request.id}/accept`, "POST");
    const [friend] = (await (await as(a, alice.token)("/v1/friends")).json()) as { id: string }[];
    expect((await as(a, alice.token)(`/v1/friends/${friend.id}`, "DELETE")).status).toBe(200);
    expect(((await (await as(b, bob.token)("/v1/friends")).json()) as unknown[]).length).toBe(0);

    down.add(b.origin);
    expect((await as(a, alice.token)("/v1/friend-computers")).status).toBe(200);
    expect((await as(a, alice.token)("/v1/friends/by-username/bob%40b.example", "PUT")).status).toBe(502);
  });
});
