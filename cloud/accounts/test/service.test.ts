import { beforeEach, describe, expect, it, vi } from "vitest";
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";
import { generateKeyPair, exportJWK, importJWK, jwtVerify, SignJWT, importPKCS8, importX509, compactVerify } from "jose";
import { cleanup, handle, hash, type Env } from "../src/index";
import { totp } from "../src/security";
import { sniff } from "../src/avatars";

class Statement {
  constructor(
    readonly db: DatabaseSync,
    readonly sql: string,
    readonly values: (string | number | null)[] = [],
  ) {}
  bind(...values: (string | number | null)[]) {
    return new Statement(this.db, this.sql, values);
  }
  async first() {
    return this.db.prepare(this.sql).get(...this.values) ?? null;
  }
  async all() {
    return { results: this.db.prepare(this.sql).all(...this.values) };
  }
  async run() {
    const result = this.db.prepare(this.sql).run(...this.values);
    return { success: true, meta: { changes: Number(result.changes) } };
  }
}
class Database {
  db = new DatabaseSync(":memory:");
  constructor() {
    this.db.exec(
      readFileSync(
        new URL("../migrations/0001_accounts.sql", import.meta.url),
        "utf8",
      ),
    );
    this.db.exec(
      readFileSync(
        new URL("../migrations/0002_passwords.sql", import.meta.url),
        "utf8",
      ),
    );
    this.db.exec(readFileSync(new URL("../migrations/0003_hosts.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0004_owner_pairings.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0005_usernames.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0006_directory_and_friend_settings.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0007_host_presence.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0008_keyboard_and_mouse.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0009_devices.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0010_device_reach.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0011_knocks.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0012_friend_browse.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0013_host_viewers.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0014_preview_requests.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0015_diagnostics.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0016_friend_mic.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0017_two_step.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0018_linked_devices.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0019_friend_cam.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0020_avatars.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0021_federation.sql", import.meta.url), "utf8"));
    this.db.exec(readFileSync(new URL("../migrations/0022_relays.sql", import.meta.url), "utf8"));
  }
  prepare(sql: string) {
    return new Statement(this.db, sql);
  }
  async batch(statements: Statement[]) {
    this.db.exec("BEGIN");
    try {
      const out = [];
      for (const s of statements) out.push(await s.run());
      this.db.exec("COMMIT");
      return out;
    } catch (e) {
      this.db.exec("ROLLBACK");
      throw e;
    }
  }
}
const base = "https://accounts.example.test";
let db: Database, env: Env;
const tokens = {
  alice: "a".repeat(64),
  bob: "b".repeat(64),
  mallory: "c".repeat(64),
};
async function call(
  path: string,
  actor: keyof typeof tokens | null = "alice",
  method = "GET",
  data?: unknown,
  extra: Record<string, string> = {},
) {
  const headers: Record<string, string> = { ...extra };
  if (actor) headers.authorization = `Bearer ${tokens[actor]}`;
  if (data !== undefined) headers["content-type"] = "application/json";
  return handle(
    new Request(base + path, {
      method,
      headers,
      body: data === undefined ? undefined : JSON.stringify(data),
    }),
    env,
  );
}
async function friendship() {
  expect((await call("/v1/friends/bob", "alice", "PUT")).status).toBe(202);
  expect((await call("/v1/friends/alice/accept", "bob", "POST")).status).toBe(
    200,
  );
}
async function computer() {
  const r = await call("/v1/computers", "alice", "POST", {
    name: "Desktop",
    platform: "windows",
  });
  expect(r.status).toBe(201);
  const id = (await r.json()).id as string;
  // A host that is online and sharing, so claims in these tests have somewhere to point.
  db.db
    .prepare("INSERT INTO host_keys(computer,thumbprint,certificate_fp,credential_hash,last_seen,sharing,pc,relay) VALUES(?,?,?,?,?,1,?,?)")
    .run(id, `thumb-${id}`, "ab".repeat(32), `cred-${id}`, Math.floor(Date.now() / 1000), "00000000-0000-4000-8000-0000000000c1", "https://relay.example");
  return id;
}
async function invitation(host: string) {
  const r = await call("/v1/requests", "bob", "POST", {
    computer: host,
    permissions: ["view", "audio", "gamepad"],
  });
  expect(r.status).toBe(201);
  return (await r.json()).id as string;
}
beforeEach(async () => {
  db = new Database();
  const { privateKey } = await generateKeyPair("ES256", { extractable: true });
  env = {
    DB: db as unknown as D1Database,
    PUBLIC_ORIGIN: base,
    GITHUB_CLIENT_ID: "test-client",
    GITHUB_CLIENT_SECRET: "test-secret",
    GRANT_PRIVATE_JWK: JSON.stringify(await exportJWK(privateKey)),
  };
  for (const [id, token] of Object.entries(tokens)) {
    await db
      .prepare("INSERT INTO accounts(id,github_id,handle,handle_lower,name) VALUES(?,?,?,?,?)")
      .bind(id, id, id, id, id)
      .run();
    await db
      .prepare("INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)")
      .bind(await hash(token), id, Math.floor(Date.now() / 1000) + 3600)
      .run();
  }
});
describe("authentication", () => {
  it("needs a bearer session, ignores cookies and ends it on sign out", async () => {
    expect((await call("/v1/friends", null)).status).toBe(401);
    const cookie = new Request(base + "/v1/friends", { headers: { cookie: `__Host-secpar-session=${tokens.alice}` } });
    expect((await handle(cookie, env)).status).toBe(401);
    expect((await call("/auth/logout", "alice", "POST")).status).toBe(204);
    expect((await call("/v1/me")).status).toBe(401);
  });
  it("never ends a sign-in because of its age, not in the hourly clean-up either", async () => {
    // As the older server saved it: 30 days, long gone, on a computer that was off all that time.
    db.db.exec("UPDATE sessions SET expires=1");
    await cleanup(env);
    expect((await call("/v1/me")).status).toBe(200);
    expect((await (await call("/v1/me/devices")).json()).devices).toHaveLength(1);
    expect((await call("/auth/logout", "alice", "POST")).status).toBe(204);
    expect((await call("/v1/me")).status).toBe(401);
  });
  it("has no browser sign-in, GitHub or device flow any more", async () => {
    for (const path of ["/auth/sign-in", "/auth/register", "/auth/forgot", "/auth/verify", "/auth/github", "/auth/callback", "/auth/device", "/auth/device/token", "/auth/start", "/activate", "/account"])
      expect([401, 404], path).toContain((await handle(new Request(base + path), env)).status);
  });
});

describe("friend and guest boundaries", () => {
  it("a friend request grants no access and cannot be self-accepted", async () => {
    const host = await computer();
    expect((await call("/v1/friends/bob", "alice", "PUT")).status).toBe(202);
    expect((await call("/v1/friends/bob/accept", "alice", "POST")).status).toBe(
      404,
    );
    expect(
      (
        await call("/v1/requests", "bob", "POST", {
          computer: host,
          permissions: ["view"],
        })
      ).status,
    ).toBe(403);
  });
  it("only the owner approves and only the intended guest claims one limited signed grant", async () => {
    await friendship();
    const host = await computer();
    const id = await invitation(host);
    expect(
      (
        await call(`/v1/requests/${id}/approve`, "bob", "POST", {
          permissions: ["view"],
        })
      ).status,
    ).toBe(403);
    expect(
      (await call(`/v1/requests/${id}/claim`, "mallory", "POST")).status,
    ).toBe(404);
    expect(
      (
        await call(`/v1/requests/${id}/approve`, "alice", "POST", {
          permissions: ["view", "keyboard"],
        })
      ).status,
    ).toBe(400);
    expect(
      (
        await call(`/v1/requests/${id}/approve`, "alice", "POST", {
          permissions: ["view", "gamepad"],
        })
      ).status,
    ).toBe(200);
    const claims = await Promise.all([
      call(`/v1/requests/${id}/claim`, "bob", "POST"),
      call(`/v1/requests/${id}/claim`, "bob", "POST"),
    ]);
    expect(claims.map((r) => r.status).sort()).toEqual([200, 409]);
    const token = (await claims.find((r) => r.status === 200)!.json()).grant;
    const keys = await (
      await handle(new Request(base + "/.well-known/jwks.json"), env)
    ).json();
    expect(keys.keys[0].d).toBeUndefined();
    const { payload } = await jwtVerify(
      token,
      await importJWK(keys.keys[0], "ES256"),
      { issuer: base, audience: host },
    );
    expect(payload.sub).toBe("bob");
    expect(payload.jti).toBe(id);
    expect(payload.permissions).toEqual(["gamepad", "view"]);
    expect(payload.exp! - payload.iat!).toBeLessThanOrEqual(60);
    await expect(
      jwtVerify(token, await importJWK(keys.keys[0], "ES256"), {
        issuer: base,
        audience: "different-host",
      }),
    ).rejects.toThrow();
  });
  it("blocking revokes claimed access and prevents new invitations in both directions", async () => {
    await friendship();
    const host = await computer();
    const id = await invitation(host);
    await call(`/v1/requests/${id}/approve`, "alice", "POST", {
      permissions: ["view"],
    });
    await call(`/v1/requests/${id}/claim`, "bob", "POST");
    expect(
      (await (await call(`/v1/requests/${id}`, "bob")).json()).active,
    ).toBe(true);
    await call("/v1/blocks/alice", "bob", "PUT");
    expect(
      (await (await call(`/v1/requests/${id}`, "alice")).json()).active,
    ).toBe(false);
    expect((await call("/v1/friends/alice", "bob", "PUT")).status).toBe(404);
    expect((await call("/v1/friends/bob", "alice", "PUT")).status).toBe(404);
    expect(
      (
        await call("/v1/requests", "bob", "POST", {
          computer: host,
          permissions: ["view"],
        })
      ).status,
    ).toBe(403);
  });
  it("keeps logs a signed-in app sends, unread, and refuses junk", async () => {
    const log = "1795951000 stream: per second 60 captured\n".repeat(5000);
    const sent = await call("/v1/diagnostics", "alice", "POST", { device: "DESKTOP-1", platform: "windows", version: "4.2.0-r37", files: { "host.log": log, "connect.log": "x" } });
    expect(sent.status).toBe(201);
    const row = db.db.prepare("SELECT account,device,read,files FROM diagnostics").get() as { account: string; device: string; read: number; files: string };
    expect([row.account, row.device, row.read]).toEqual(["alice", "DESKTOP-1", 0]);
    expect(JSON.parse(row.files)["host.log"]).toBe(log);
    expect((await call("/v1/diagnostics", "alice", "POST", { device: "x", platform: "windows", version: "1", files: { "../evil": "x" } })).status).toBe(400);
    expect((await call("/v1/diagnostics", "alice", "POST", { device: "x", platform: "windows", version: "1", files: { "a.log": "x".repeat(2_100_000) } })).status).toBe(413);
  });
  it("marks view-only thumbnail requests so owners can tell them apart", async () => {
    await friendship();
    const host = await computer();
    const ask = async (permissions: string[], preview?: boolean) =>
      (await (await call("/v1/requests", "bob", "POST", { computer: host, permissions, preview })).json()).id as string;
    const thumb = await ask(["view"], true);
    const using = await ask(["view", "audio"], true);
    const plain = await ask(["view"]);
    const rows = (await (await call("/v1/requests", "alice")).json()) as { id: string; preview: number }[];
    const flag = (id: string) => rows.find((r) => r.id === id)?.preview;
    expect([flag(thumb), flag(using), flag(plain)]).toEqual([1, 0, 0]);
  });
  it("does not issue admin permissions or expired grants", async () => {
    await friendship();
    const host = await computer();
    expect(
      (
        await call("/v1/requests", "bob", "POST", {
          computer: host,
          permissions: ["unlock"],
        })
      ).status,
    ).toBe(400);
    const id = await invitation(host);
    await db
      .prepare("UPDATE connection_requests SET expires=0 WHERE id=?")
      .bind(id)
      .run();
    expect(
      (
        await call(`/v1/requests/${id}/approve`, "alice", "POST", {
          permissions: ["view"],
        })
      ).status,
    ).toBe(409);
    expect((await call(`/v1/requests/${id}/claim`, "bob", "POST")).status).toBe(
      403,
    );
  });
});

describe("configuration and resource limits", () => {
  it("does not consume an approved claim while signing is unconfigured", async () => {
    await friendship();
    const host = await computer();
    const id = await invitation(host);
    await call(`/v1/requests/${id}/approve`, "alice", "POST", {
      permissions: ["view"],
    });
    const key = env.GRANT_PRIVATE_JWK;
    env.GRANT_PRIVATE_JWK = "";
    expect((await call(`/v1/requests/${id}/claim`, "bob", "POST")).status).toBe(
      503,
    );
    env.GRANT_PRIVATE_JWK = key;
    expect((await call(`/v1/requests/${id}/claim`, "bob", "POST")).status).toBe(
      200,
    );
  });
});

describe("blocked people", () => {
  it("lists only the current account's blocks and supports unblocking", async () => {
    expect((await call("/v1/blocks/bob", "alice", "PUT")).status).toBe(200);
    const blocked = await (await call("/v1/blocks")).json();
    expect(blocked.map((user: { id: string }) => user.id)).toEqual(["bob"]);
    expect(await (await call("/v1/blocks", "mallory")).json()).toEqual([]);
    expect((await call("/v1/blocks", null)).status).toBe(401);
    expect((await call("/v1/blocks/bob", "alice", "DELETE")).status).toBe(200);
    expect(await (await call("/v1/blocks")).json()).toEqual([]);
  });
});


// Disposable, publicly committed certificate/key. Never a production identity.
const hostCertificate=readFileSync(new URL("./fixtures/host-cert.pem",import.meta.url),"utf8");
const hostPrivate=readFileSync(new URL("./fixtures/host-key.pem",import.meta.url),"utf8");
async function hostProof(challenge:string,actor:string,changes:Record<string,unknown>={}, audience=base, typ="secpar-host-enrollment+jwt") {
  const encoded=hostCertificate.replace(/-----[^-]+-----/g,"").replace(/\s/g,"");
  const fp=Buffer.from(await crypto.subtle.digest("SHA-256",Buffer.from(encoded,"base64"))).toString("hex");
  return new SignJWT({purpose:"secpar-host-enrollment",challenge,tls_fingerprint:fp,name:"Fixture Windows",platform:"windows",...changes})
    .setProtectedHeader({alg:"ES256",typ}).setIssuer("secpar-host").setSubject(actor).setAudience(audience).setIssuedAt().setExpirationTime("60s").sign(await importPKCS8(hostPrivate,"ES256"));
}
async function startHost(actor:keyof typeof tokens="alice") {
  const response=await call("/v1/host-enrollment/start",actor,"POST");expect(response.status).toBe(201);
  return await response.json() as {challenge:string};
}
async function finishHost(challenge:string,actor:keyof typeof tokens="alice",proof?:string) {
  return call("/v1/host-enrollment/finish",actor,"POST",{certificate:hostCertificate,proof:proof??await hostProof(challenge,actor)});
}
async function machine(path:string,credential:string,method="GET",data?:unknown) {
  return call(path,null,method,data,{authorization:`Bearer ${credential}`});
}
async function enrolledHost() {
  const {challenge}=await startHost();const response=await finishHost(challenge);expect(response.status).toBe(201);
  return await response.json() as {computer:string;credential:string;certificate_fp:string};
}
describe("host enrollment and machine scope",()=>{
  it("verifies the public proof generated by the Rust host signer",async()=>{
    const vector=JSON.parse(readFileSync(new URL("./fixtures/rust-host-proof.json",import.meta.url),"utf8"));
    const verified=await compactVerify(vector.proof,await importX509(vector.certificate,"ES256"),{algorithms:["ES256"]});
    expect(verified.protectedHeader.typ).toBe("secpar-host-enrollment+jwt");
    const claims=JSON.parse(new TextDecoder().decode(verified.payload));
    expect(claims.aud).toBe("https://accounts.secpar.win");expect(claims.sub).toBe("interop-fixture");
    expect(claims.purpose).toBe("secpar-host-enrollment");expect(claims.exp-claims.iat).toBe(90);
  });

  it("requires private-key proof and an owner-bound, one-use challenge",async()=>{
    expect((await call("/v1/host-enrollment/start",null,"POST")).status).toBe(401);
    const {challenge}=await startHost();
    expect((await finishHost(challenge,"bob",await hostProof(challenge,"alice"))).status).toBe(403);
    expect((await finishHost(challenge,"alice",await hostProof(challenge,"alice",{tls_fingerprint:"0".repeat(64)}))).status).toBe(403);
    const results=await Promise.all([finishHost(challenge),finishHost(challenge)]);
    expect(results.map(r=>r.status).sort()).toEqual([201,409]);
    const linked=await results.find(r=>r.status===201)!.json();
    expect(linked.credential).toMatch(/^h1_[a-f0-9]{64}$/);
    const stored=db.db.prepare("SELECT * FROM host_keys").get()!;
    expect(stored.credential_hash).toBe(await hash(linked.credential));
    expect(stored.sharing).toBe(0);
    expect(db.db.prepare("SELECT count(*) AS n FROM computers").get()?.n).toBe(1);
    const reuse=await finishHost(challenge);expect(reuse.status).toBe(409);
  });
  it("expires challenges and rejects other audiences without burning a valid challenge",async()=>{
    const first=await startHost();
    const wrong=await hostProof(first.challenge,"alice",{},"https://other.invalid");
    expect((await finishHost(first.challenge,"alice",wrong)).status).toBe(403);
    const wrongType=await hostProof(first.challenge,"alice",{},base,"JWT");
    expect((await finishHost(first.challenge,"alice",wrongType)).status).toBe(403);
    const valid=await hostProof(first.challenge,"alice");
    const parts=valid.split(".");const signature=Buffer.from(parts[2],"base64url");signature[0]^=1;
    expect((await finishHost(first.challenge,"alice",parts.slice(0,2).join(".")+"."+signature.toString("base64url"))).status).toBe(403);
    expect((await finishHost(first.challenge)).status).toBe(201);
    const second=await startHost();db.db.exec("UPDATE host_challenges SET expires=0");
    expect((await finishHost(second.challenge)).status).toBe(409);
  });
  it("shows the owner who is using a computer, as its host reported",async()=>{
    const host=await enrolledHost();
    const names=["Galaxy S23","@bob","x".repeat(65),"badname",7,"a","b","c","d","e","f","g"];
    const beat=await machine("/v1/host/heartbeat",host.credential,"POST",{sharing:true,pc:"00000000-0000-4000-8000-0000000000c1",relay:"https://relay.example",viewers:names});
    expect(beat.status).toBe(200);
    // The host learns its owner's username, to list the owner's own devices under it.
    expect((await beat.json() as {owner_handle:string}).owner_handle).toBe("alice");
    const list=await (await call("/v1/computers","alice")).json();
    const mine=list.find((c:{id:string})=>c.id===host.computer);
    expect(mine.viewers).toEqual(["Galaxy S23","@bob","a","b","c","d","e","f"]);
    await machine("/v1/host/heartbeat",host.credential,"POST",{sharing:true,pc:"00000000-0000-4000-8000-0000000000c1",relay:"https://relay.example"});
    const after=(await (await call("/v1/computers","alice")).json()).find((c:{id:string})=>c.id===host.computer);
    expect(after.viewers).toEqual([]);
  });
  it("scopes machine credentials away from account, friendship and other hosts",async()=>{
    const host=await enrolledHost();
    expect((await machine("/v1/host/status",host.credential)).status).toBe(200);
    expect((await machine("/v1/host/heartbeat",host.credential,"POST")).status).toBe(200);
    expect((await machine("/v1/me",host.credential)).status).toBe(401);
    expect((await machine("/v1/friends",host.credential)).status).toBe(401);
    expect((await machine("/v1/host/not-allowed",host.credential)).status).toBe(403);
    expect((await call("/v1/host/status","alice")).status).toBe(401);
    const foreign=crypto.randomUUID();const request=crypto.randomUUID();
    db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(foreign,"bob","Other PC","linux",1);
    db.db.prepare("INSERT INTO connection_requests(id,computer,owner,guest,requested,state,expires) VALUES(?,?,?,?,?,?,?)").run(request,foreign,"bob","alice",'["view"]',"pending",Math.floor(Date.now()/1000)+60);
    expect((await machine(`/v1/host/requests/${request}`,host.credential)).status).toBe(404);
    const other=await startHost("bob");
    expect((await finishHost(other.challenge,"bob")).status).toBe(409);
    expect((await call(`/v1/computers/${host.computer}/link`,"bob","DELETE")).status).toBe(404);
    expect((await call(`/v1/computers/${host.computer}/link`,"alice","DELETE")).status).toBe(200);
    expect((await machine("/v1/host/status",host.credential)).status).toBe(401);
  });
  it("rotates only machine credentials and revokes existing guest leases on relinking",async()=>{
    await friendship();const host=await enrolledHost();
    await machine("/v1/host/heartbeat",host.credential,"POST",{sharing:true,pc:"00000000-0000-4000-8000-0000000000c1",relay:"https://relay.example"});
    const request=await invitation(host.computer);
    await call(`/v1/requests/${request}/approve`,"alice","POST",{permissions:["view"]});
    await call(`/v1/requests/${request}/claim`,"bob","POST");
    expect((await (await machine(`/v1/host/requests/${request}`,host.credential)).json()).active).toBe(true);
    const {challenge}=await startHost();const next=await (await finishHost(challenge)).json();
    expect(next.computer).toBe(host.computer);expect(next.certificate_fp).toBe(host.certificate_fp);
    expect((await machine("/v1/host/status",host.credential)).status).toBe(401);
    expect((await (await machine(`/v1/host/requests/${request}`,next.credential)).json()).active).toBe(false);
    expect((await call("/v1/me","alice")).status).toBe(200);
  });
  it("keeps host discovery private and disabled until guest sharing is implemented",async()=>{
    await friendship();const host=await enrolledHost();
    await machine("/v1/host/heartbeat",host.credential,"POST");
    expect(await (await call("/v1/friend-computers","bob")).json()).toEqual([]);
    // Exercise the future discovery guard without exposing a production enable endpoint.
    db.db.exec("UPDATE host_keys SET sharing=1");
    expect((await (await call("/v1/friend-computers","bob")).json()).map((c:{id:string})=>c.id)).toEqual([host.computer]);
    expect(await (await call("/v1/friend-computers","mallory")).json()).toEqual([]);
    await call("/v1/blocks/bob","alice","PUT");
    expect(await (await call("/v1/friend-computers","bob")).json()).toEqual([]);
  });
});

describe("same-account owner pairing", () => {
  async function request(host: { computer: string }) {
    const r = await call("/v1/owner-pairings", "alice", "POST", { computer: host.computer, device: "Fixture laptop" });
    expect(r.status).toBe(201);
    return await r.json() as { id: string; expires: number };
  }
  function link(host: { certificate_fp: string }, token = "one-use-fixture") {
    return `secpar://pair?n=Fixture&h=192.168.1.2&p=48999&fp=${host.certificate_fp}&t=${token}`;
  }
  it("shows only owned machines and their actual enrollment/presence", async () => {
    const host = await enrolledHost();
    const offline = await (await call("/v1/computers", "alice")).json();
    expect(offline).toMatchObject([{ id: host.computer, linked: 1, online: 0, certificate_fp: host.certificate_fp }]);
    expect(JSON.stringify(offline)).not.toContain(host.credential);
    await machine("/v1/host/heartbeat", host.credential, "POST");
    expect((await (await call("/v1/computers", "alice")).json())[0].online).toBe(1);
    expect(await (await call("/v1/computers", "bob")).json()).toEqual([]);
    expect((await call("/v1/computers", null)).status).toBe(401);
  });
  it("holds a waiting host until a device asks to pair", async () => {
    const host = await enrolledHost();
    let started = Date.now();
    expect(await (await machine("/v1/host/owner-pairings?wait=2", host.credential)).json()).toEqual([]);
    expect(Date.now() - started).toBeGreaterThanOrEqual(1900);
    started = Date.now();
    const held = machine("/v1/host/owner-pairings?wait=25", host.credential);
    await new Promise((r) => setTimeout(r, 300));
    const pair = await request(host);
    expect((await (await held).json()).map((j: { id: string }) => j.id)).toEqual([pair.id]);
    expect(Date.now() - started).toBeLessThan(5000);
  }, 15000);
  it("round-trips an encrypted one-use result only to the requesting device session", async () => {
    const host = await enrolledHost(), pair = await request(host);
    expect((await call(`/v1/owner-pairings/${pair.id}`)).status).toBe(202);
    const jobs = await (await machine("/v1/host/owner-pairings", host.credential)).json();
    expect(jobs).toEqual([{ id: pair.id, device_name: "Fixture laptop", expires: pair.expires }]);
    expect((await machine(`/v1/host/owner-pairings/${pair.id}`, host.credential, "POST", { link: link(host) })).status).toBe(200);
    const stored = db.db.prepare("SELECT * FROM owner_pairings").get()!;
    expect(stored.sealed).toMatch(/^[\w-]+\.[\w-]+$/);
    expect(JSON.stringify(stored)).not.toContain("one-use-fixture");
    expect(JSON.stringify(stored)).not.toContain("secpar://");
    const otherSession = "e".repeat(64);
    db.db.prepare("INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)").run(await hash(otherSession), "alice", pair.expires);
    expect((await call(`/v1/owner-pairings/${pair.id}`, null, "GET", undefined, { authorization: `Bearer ${otherSession}` })).status).toBe(404);
    expect((await call(`/v1/owner-pairings/${pair.id}`, "bob")).status).toBe(404);
    const delivered = await call(`/v1/owner-pairings/${pair.id}`);
    expect(delivered.status).toBe(200);
    expect(await delivered.json()).toMatchObject({ link: link(host), certificate_fp: host.certificate_fp });
    expect((await call(`/v1/owner-pairings/${pair.id}`)).status).toBe(404);
    expect(db.db.prepare("SELECT count(*) AS n FROM owner_pairings").get()?.n).toBe(0);
  });
  it("does not grant friendship or machine tokens owner authorization", async () => {
    await friendship(); const host = await enrolledHost(), pair = await request(host);
    expect((await call("/v1/owner-pairings", "bob", "POST", { computer: host.computer, device: "Other" })).status).toBe(404);
    expect((await machine("/v1/owner-pairings", host.credential, "POST", { computer: host.computer, device: "Other" })).status).toBe(401);
    expect((await call(`/v1/host/owner-pairings/${pair.id}`, "alice", "POST", { link: link(host) })).status).toBe(401);
    const second = "h1_" + "f".repeat(64), secondId = crypto.randomUUID();
    db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(secondId, "alice", "Second owned PC", "linux", 1);
    db.db.prepare("INSERT INTO host_keys(computer,thumbprint,certificate_fp,credential_hash) VALUES(?,?,?,?)").run(secondId, "second-fixture", host.certificate_fp, await hash(second));
    expect(await (await machine("/v1/host/owner-pairings", second)).json()).toEqual([]);
    expect((await machine(`/v1/host/owner-pairings/${pair.id}`, second, "POST", { link: link(host) })).status).toBe(404);
  });
  it("rejects mismatched identities and malformed pairing links without burning the request", async () => {
    const host = await enrolledHost(), pair = await request(host);
    for (const bad of [link(host).replace(host.certificate_fp, "0".repeat(64)), link(host) + "&t=duplicate", link(host).replace("192.168.1.2", "https://evil.test"), link(host) + "#fragment", link(host).replace("secpar:", "https:")]) {
      expect((await machine(`/v1/host/owner-pairings/${pair.id}`, host.credential, "POST", { link: bad })).status).toBe(400);
    }
    expect((await machine(`/v1/host/owner-pairings/${pair.id}`, host.credential, "POST", { link: link(host) })).status).toBe(200);
    expect((await machine(`/v1/host/owner-pairings/${pair.id}`, host.credential, "POST", { link: link(host, "replacement") })).status).toBe(404);
    const results = await Promise.all([call(`/v1/owner-pairings/${pair.id}`), call(`/v1/owner-pairings/${pair.id}`)]);
    expect(results.map(r => r.status).sort()).toEqual([200, 404]);
  });
  it("bounds pending requests and invalidates them on expiry, cancellation, unlink and relink", async () => {
    const host = await enrolledHost(), pair = await request(host);
    for (let i = 0; i < 7; i++) await request(host);
    expect((await call("/v1/owner-pairings", "alice", "POST", { computer: host.computer, device: "Ninth" })).status).toBe(429);
    expect((await call(`/v1/owner-pairings/${pair.id}`, "bob", "DELETE")).status).toBe(404);
    expect((await call(`/v1/owner-pairings/${pair.id}`, "alice", "DELETE")).status).toBe(200);
    expect((await call(`/v1/owner-pairings/${pair.id}`)).status).toBe(404);
    const expiring = await request(host);
    db.db.prepare("UPDATE owner_pairings SET expires=0 WHERE id=?").run(expiring.id);
    expect((await call(`/v1/owner-pairings/${expiring.id}`)).status).toBe(404);
    expect((await machine(`/v1/host/owner-pairings/${expiring.id}`, host.credential, "POST", { link: link(host) })).status).toBe(404);
    const old = await request(host), challenge = await startHost();
    const next = await (await finishHost(challenge.challenge)).json();
    expect((await call(`/v1/owner-pairings/${old.id}`)).status).toBe(404);
    expect(await (await machine("/v1/host/owner-pairings", next.credential)).json()).toEqual([]);
    const revoked = await request(host);
    await machine("/v1/host/link", next.credential, "DELETE");
    expect((await call(`/v1/owner-pairings/${revoked.id}`)).status).toBe(404);
  });
  it("authenticates result ciphertext and request context", async () => {
    const host = await enrolledHost(), first = await request(host), second = await request(host);
    await machine(`/v1/host/owner-pairings/${first.id}`, host.credential, "POST", { link: link(host) });
    const sealed = db.db.prepare("SELECT sealed FROM owner_pairings WHERE id=?").get(first.id)?.sealed;
    db.db.prepare("UPDATE owner_pairings SET sealed=? WHERE id=?").run(sealed, second.id);
    expect((await call(`/v1/owner-pairings/${second.id}`)).status).toBe(409);
    expect((await call(`/v1/owner-pairings/${first.id}`)).status).toBe(200);
  });
  it("stops offering pairing work for a signed-out requester", async () => {
    const host = await enrolledHost(), pair = await request(host);
    expect((await call("/auth/logout", "alice", "POST")).status).toBe(204);
    expect(await (await machine("/v1/host/owner-pairings", host.credential)).json()).toEqual([]);
    expect((await machine(`/v1/host/owner-pairings/${pair.id}`, host.credential, "POST", { link: link(host) })).status).toBe(404);
  });
});

describe("usernames", () => {
  const add = (name: string, actor: keyof typeof tokens = "alice", method = "PUT") =>
    call("/v1/friends/by-username/" + name, actor, method);
  const pending = (id: string) =>
    db.db.prepare("SELECT requester,state FROM friends WHERE a=? OR b=?").all(id, id);
  it("adds a friend by username without regard to case, a leading @ or spaces", async () => {
    for (const name of ["bob", "BOB", "BoB", "%40bob", "%40Bob", "%20bob%20"]) {
      db.db.exec("DELETE FROM friends");
      const r = await add(name);
      expect(r.status, name).toBe(202);
      expect(await r.json()).toEqual({ state: "pending" });
      expect(pending("bob")).toEqual([{ requester: "alice", state: "pending" }]);
    }
    expect((await call("/v1/friends/alice/accept", "bob", "POST")).status).toBe(200);
    const list = await (await call("/v1/friends", "bob")).json();
    expect(list).toEqual([
      expect.objectContaining({ id: "alice", handle: "alice", state: "accepted" }),
    ]);
  });
  it("answers unknown, blocked, self and malformed names the same way", async () => {
    expect((await call("/v1/blocks/mallory", "alice", "PUT")).status).toBe(200);
    const answers = [];
    for (const name of ["nobody", "alice", "ALICE", "mallory", "a", "x".repeat(31), "a-b", "%ZZ", "%00"]) {
      const r = await add(name);
      answers.push([r.status, await r.json()]);
    }
    expect((await call("/v1/blocks/alice", "bob", "PUT")).status).toBe(200);
    const blockedByTarget = await add("bob");
    answers.push([blockedByTarget.status, await blockedByTarget.json()]);
    for (const a of answers) expect(a).toEqual([404, { error: "account_unavailable" }]);
    expect(db.db.prepare("SELECT count(*) AS n FROM friends").get()?.n).toBe(0);
  });
  it("needs a session, only accepts PUT and is rate limited", async () => {
    expect((await call("/v1/friends/by-username/bob", null, "PUT")).status).toBe(401);
    expect((await add("bob", "alice", "GET")).status).toBe(404);
    let last = 0;
    for (let i = 0; i < 21; i++) last = (await add("nobody")).status;
    expect(last).toBe(429);
  });
  it("offers no unauthenticated way to list or search usernames", async () => {
    expect((await call("/v1/friends/by-username/", "alice", "GET")).status).toBe(404);
    expect((await call("/v1/users?q=b", "alice")).status).toBe(404);
    expect((await call("/v1/friends/by-username", "alice", "PUT")).status).toBe(404);
  });
  it("keeps the account id route working for older apps", async () => {
    expect((await call("/v1/friends/bob", "alice", "PUT")).status).toBe(202);
    expect((await call("/v1/friends/alice", "alice", "PUT")).status).toBe(400);
    expect((await call("/v1/friends/nobody", "alice", "PUT")).status).toBe(404);
    expect((await call("/v1/friends/alice/accept", "bob", "POST")).status).toBe(200);
    expect((await call("/v1/friends/alice", "bob", "DELETE")).status).toBe(200);
  });

  describe("migration 0005", () => {
    it("lowercases, fixes the charset and renames later duplicates", () => {
      const old = new DatabaseSync(":memory:");
      for (const f of ["0001_accounts", "0002_passwords", "0003_hosts", "0004_owner_pairings"])
        old.exec(readFileSync(new URL(`../migrations/${f}.sql`, import.meta.url), "utf8"));
      const long = "a".repeat(30);
      const seed = [
        ["id-1", "Alice"],
        ["id-2", "alice"],
        ["id-3", "ALICE"],
        ["id-4", "alice_2"],
        ["id-5", "octo-cat"],
        ["id-6", "Octo_Cat"],
        ["id-7", "x"],
        ["id-8", long],
        ["id-9", long.toUpperCase()],
        ["id-10", "z".repeat(80)],
        ["id-11", "unique-Name"],
      ];
      for (const [id, h] of seed)
        old.prepare("INSERT INTO accounts(id,github_id,handle,name) VALUES(?,?,?,?)").run(id, id, h, h);
      old.exec("INSERT INTO friends(a,b,requester,state) VALUES('id-1','id-5','id-1','pending')");
      old.exec(readFileSync(new URL("../migrations/0005_usernames.sql", import.meta.url), "utf8"));
      const rows = old.prepare("SELECT id,handle,handle_lower FROM accounts ORDER BY rowid").all() as {
        id: string; handle: string; handle_lower: string;
      }[];
      const byId = Object.fromEntries(rows.map((r) => [r.id, r]));
      expect(byId["id-1"]).toMatchObject({ handle: "Alice", handle_lower: "alice" });
      expect(byId["id-3"]).toMatchObject({ handle: "alice_3", handle_lower: "alice_3" });
      // alice_2 already exists, so the second Alice gets an id based name.
      expect(byId["id-2"].handle_lower).toBe("alice_id2");
      expect(byId["id-4"]).toMatchObject({ handle: "alice_2", handle_lower: "alice_2" });
      expect(byId["id-5"]).toMatchObject({ handle: "octo_cat", handle_lower: "octo_cat" });
      expect(byId["id-6"]).toMatchObject({ handle_lower: "octo_cat_2" });
      expect(byId["id-7"]).toMatchObject({ handle: "x__", handle_lower: "x__" });
      expect(byId["id-8"].handle_lower).toBe(long);
      expect(byId["id-9"].handle_lower).toBe("a".repeat(28) + "_2");
      expect(byId["id-10"].handle).toBe("z".repeat(30));
      expect(byId["id-11"]).toMatchObject({ handle: "unique_Name", handle_lower: "unique_name" });
      const lowers = rows.map((r) => r.handle_lower);
      expect(new Set(lowers).size).toBe(rows.length);
      for (const r of rows) expect(r.handle_lower).toMatch(/^[a-z0-9_]{3,30}$/);
      // Friendships stay and the scratch table is gone.
      expect(old.prepare("SELECT count(*) AS n FROM friends").get()?.n).toBe(1);
      expect(old.prepare("SELECT name FROM sqlite_master WHERE name='handle_fix'").get()).toBeUndefined();
      expect(() =>
        old.prepare("INSERT INTO accounts(id,github_id,handle,handle_lower,name) VALUES('n','n','ALICE','alice','n')").run(),
      ).toThrow();
      // A row from an older Worker without handle_lower is still accepted.
      old.prepare("INSERT INTO accounts(id,github_id,handle,name) VALUES('late','late','Late','Late')").run();
    });
  });
});

describe("user directory", () => {
  const list = async (query: string, actor: keyof typeof tokens = "alice") => {
    const r = await call("/v1/directory" + query, actor);
    expect(r.status).toBe(200);
    return (await r.json()) as { handle: string; relation: string; cursor: string }[];
  };
  const show = (actor: keyof typeof tokens) =>
    call("/v1/me/visibility", actor, "PUT", { visible: true });
  it("hides every account until its owner opts in", async () => {
    expect(await list("")).toEqual([]);
    expect(await list("?q=bob")).toEqual([]);
    expect((await show("bob")).status).toBe(200);
    expect((await list("?q=bo")).map((r) => r.handle)).toEqual(["bob"]);
    expect(((await (await call("/v1/me", "bob")).json()) as { visible: boolean }).visible).toBe(true);
    expect((await call("/v1/me/visibility", "bob", "PUT", { visible: false })).status).toBe(200);
    expect(await list("?q=bob")).toEqual([]);
  });
  it("validates the visibility value and needs a session", async () => {
    expect((await call("/v1/me/visibility", "bob", "PUT", { visible: "yes" })).status).toBe(400);
    expect((await call("/v1/me/visibility", null, "PUT", { visible: true })).status).toBe(401);
    expect((await call("/v1/directory", null)).status).toBe(401);
  });
  it("searches by prefix without regard to case and treats wildcards as plain text", async () => {
    await show("bob");
    await show("mallory");
    expect((await list("?q=B")).map((r) => r.handle)).toEqual(["bob"]);
    expect((await list("?q=%40MAL")).map((r) => r.handle)).toEqual(["mallory"]);
    expect((await list("")).map((r) => r.handle)).toEqual(["bob", "mallory"]);
    for (const bad of ["%25", "_", "b_b", "b%25", "a-b", "x".repeat(31)]) {
      expect(await list("?q=" + bad), bad).toEqual([]);
    }
  });
  it("leaves out the caller and anyone blocked in either direction", async () => {
    await show("alice");
    await show("bob");
    await show("mallory");
    expect((await list("")).map((r) => r.handle)).toEqual(["bob", "mallory"]);
    await call("/v1/blocks/bob", "alice", "PUT");
    expect((await list("")).map((r) => r.handle)).toEqual(["mallory"]);
    await call("/v1/blocks/alice", "mallory", "PUT");
    expect(await list("")).toEqual([]);
  });
  it("shows the relation and pages by cursor", async () => {
    await show("bob");
    await show("mallory");
    expect((await list("")).map((r) => r.relation)).toEqual(["none", "none"]);
    await call("/v1/friends/by-username/bob", "alice", "PUT");
    expect((await list("")).map((r) => r.relation)).toEqual(["requested", "none"]);
    expect((await list("", "bob")).map((r) => r.relation)).toEqual(["none"]);
    await show("alice");
    expect((await list("", "bob")).map((r) => r.relation)).toEqual(["incoming", "none"]);
    await call("/v1/friends/alice/accept", "bob", "POST");
    expect((await list("")).map((r) => r.relation)).toEqual(["friend", "none"]);
    const first = await list("");
    expect((await list("?after=" + first[0].cursor)).map((r) => r.handle)).toEqual(["mallory"]);
  });
  it("returns at most 20 names and is rate limited", async () => {
    for (let i = 0; i < 25; i++) {
      const name = "user_" + String(i).padStart(2, "0");
      await db
        .prepare("INSERT INTO accounts(id,github_id,handle,handle_lower,name,visible) VALUES(?,?,?,?,?,1)")
        .bind("u" + i, "u" + i, name, name, "u")
        .run();
    }
    expect(await list("?q=user_")).toHaveLength(20);
    expect(await list("?q=userx")).toEqual([]);
    let last = 0;
    for (let i = 0; i < 60; i++) last = (await call("/v1/directory?q=a")).status;
    expect(last).toBe(429);
  });
  it("never lists invisible accounts and leaks no ids or emails", async () => {
    await show("bob");
    const rows = await list("");
    expect(JSON.stringify(rows)).not.toContain("mallory");
    expect(Object.keys(rows[0]).sort()).toEqual(["avatar", "cursor", "handle", "name", "relation"]);
  });
});

describe("per-friend host settings", () => {
  const settings = (actor: keyof typeof tokens, friend: string, data?: unknown) =>
    call(`/v1/friends/${friend}/settings`, actor, data ? "PUT" : "GET", data);
  const ask = (host: string, permissions: string[], actor: keyof typeof tokens = "bob") =>
    call("/v1/requests", actor, "POST", { computer: host, permissions });
  it("defaults to view only and ask each time", async () => {
    await friendship();
    expect(await (await settings("alice", "bob")).json()).toEqual({ input: "view", connect: "ask", keyboard: false, mouse: false, browse: false, mic: false, cam: false });
    const list = await (await call("/v1/friends", "alice")).json();
    expect(list[0]).toMatchObject({ input: "view", connect: "ask" });
  });
  it("is only for the owner and only for accepted friends", async () => {
    expect((await settings("alice", "bob", { input: "full" })).status).toBe(404);
    await friendship();
    expect((await settings("alice", "mallory", { input: "full" })).status).toBe(404);
    expect((await settings("alice", "bob", { input: "full" })).status).toBe(200);
    expect(await (await settings("bob", "alice")).json()).toEqual({ input: "view", connect: "ask", keyboard: false, mouse: false, browse: false, mic: false, cam: false });
    expect((await settings("alice", "bob", {})).status).toBe(400);
    expect((await settings("alice", "bob", { input: "admin" })).status).toBe(400);
    expect((await settings("alice", "bob", { connect: "never" })).status).toBe(400);
    expect((await settings("alice", "bob", { connect: "always" })).status).toBe(200);
    expect(await (await settings("alice", "bob")).json()).toEqual({ input: "full", connect: "always", keyboard: true, mouse: true, browse: false, mic: false, cam: false });
  });
  it("strips keyboard and mouse for a view only friend and refuses input only requests", async () => {
    await friendship();
    const host = await computer();
    const r = await ask(host, ["view", "keyboard", "mouse"]);
    expect(r.status).toBe(201);
    const made = await r.json();
    expect(made).toMatchObject({ state: "pending", permissions: ["view"] });
    expect((await ask(host, ["keyboard"])).status).toBe(403);
    expect(
      (await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view", "mouse"] })).status,
    ).toBe(400);
    expect(
      (await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view"] })).status,
    ).toBe(200);
  });
  it("leaves the microphone out until the owner allows it", async () => {
    await friendship();
    const host = await computer();
    const before = await (await ask(host, ["view", "audio", "mic"])).json();
    expect(before.permissions).toEqual(["audio", "view"]);
    expect((await ask(host, ["mic"])).status).toBe(403);
    expect((await settings("alice", "bob", { mic: "yes" })).status).toBe(400);
    expect((await settings("alice", "bob", { mic: true })).status).toBe(200);
    expect(await (await settings("alice", "bob")).json()).toMatchObject({ input: "view", mic: true });
    const after = await (await ask(host, ["view", "audio", "mic"])).json();
    expect(after.permissions).toEqual(["audio", "mic", "view"]);
    const list = await (await call("/v1/friends", "alice")).json();
    expect(list[0]).toMatchObject({ mic: true });
  });
  it("leaves the camera out until the owner allows it", async () => {
    await friendship();
    const host = await computer();
    const before = await (await ask(host, ["view", "cam"])).json();
    expect(before.permissions).toEqual(["view"]);
    expect((await settings("alice", "bob", { cam: 1 })).status).toBe(400);
    expect((await settings("alice", "bob", { cam: true })).status).toBe(200);
    expect(await (await settings("alice", "bob")).json()).toMatchObject({ mic: false, cam: true });
    const after = await (await ask(host, ["view", "cam"])).json();
    expect(after.permissions).toEqual(["cam", "view"]);
    const list = await (await call("/v1/friends", "alice")).json();
    expect(list[0]).toMatchObject({ cam: true });
  });
  it("lets keyboard and mouse be allowed apart and tells the host", async () => {
    await friendship();
    const host = await computer();
    expect((await settings("alice", "bob", { keyboard: true })).status).toBe(200);
    expect(await (await settings("alice", "bob")).json()).toEqual({ input: "view", connect: "ask", keyboard: true, mouse: false, browse: false, mic: false, cam: false });
    const made = await (await ask(host, ["view", "keyboard", "mouse"])).json();
    expect(made.permissions).toEqual(["keyboard", "view"]);
    expect((await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view", "mouse"] })).status).toBe(400);
    expect((await settings("alice", "bob", { mouse: true })).status).toBe(200);
    expect(await (await settings("alice", "bob")).json()).toEqual({ input: "full", connect: "ask", keyboard: true, mouse: true, browse: false, mic: false, cam: false });
    expect((await settings("alice", "bob", { keyboard: "yes" })).status).toBe(400);
    // Choosing the single setting again decides both.
    await settings("alice", "bob", { input: "view" });
    expect(await (await settings("alice", "bob")).json()).toEqual({ input: "view", connect: "ask", keyboard: false, mouse: false, browse: false, mic: false, cam: false });
    const list = await (await call("/v1/friends", "alice")).json();
    expect(list[0]).toMatchObject({ keyboard: false, mouse: false });
  });
  it("keeps input in the grant only for a friend with full access, and lowering it leaves the session to the host", async () => {
    await friendship();
    const host = await computer();
    await settings("alice", "bob", { input: "full" });
    const made = await (await ask(host, ["view", "keyboard", "mouse"])).json();
    expect(made.permissions).toEqual(["keyboard", "mouse", "view"]);
    expect(
      (await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view", "keyboard"] })).status,
    ).toBe(200);
    await settings("alice", "bob", { input: "view" });
    // The host reads the lowered settings and stops input; the friend keeps watching.
    const row = await (await call(`/v1/requests/${made.id}`, "alice")).json();
    expect(row.state).toBe("approved");
    expect(await (await settings("alice", "bob")).json()).toMatchObject({ keyboard: false, mouse: false });
  });
  it("drops from an approval what the owner no longer allows instead of failing", async () => {
    await friendship();
    const host = await computer();
    await settings("alice", "bob", { input: "full" });
    const made = await (await ask(host, ["view", "keyboard", "mouse"])).json();
    await settings("alice", "bob", { input: "view" });
    const approve = await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view", "keyboard", "mouse"] });
    expect(approve.status).toBe(200);
    const row = await (await call(`/v1/requests/${made.id}`, "alice")).json();
    expect(JSON.parse(row.approved)).toEqual(["view"]);
  });
  it("approves at once when the friend may connect at any time", async () => {
    await friendship();
    const host = await computer();
    await settings("alice", "bob", { connect: "always" });
    const made = await (await ask(host, ["view", "audio"])).json();
    expect(made).toMatchObject({ state: "approved", permissions: ["audio", "view"] });
    expect((await call(`/v1/requests/${made.id}/claim`, "bob", "POST")).status).toBe(200);
  });
  it("refuses a blocked friend even with connect at any time", async () => {
    await friendship();
    const host = await computer();
    await settings("alice", "bob", { connect: "always" });
    await call("/v1/blocks/bob", "alice", "PUT");
    expect((await ask(host, ["view"])).status).toBe(403);
  });
  it("names the guest and the computer on connection requests", async () => {
    await friendship();
    const host = await computer();
    await ask(host, ["view"]);
    const rows = await (await call("/v1/requests", "alice")).json();
    expect(rows[0]).toMatchObject({ guest_handle: "bob", computer_name: "Desktop", state: "pending" });
  });
  it("gives a host its friends only with the machine credential", async () => {
    expect((await call("/v1/host/friends", "alice")).status).toBe(401);
  });
  it("lets the host change what a friend may do and sees it at once", async () => {
    await friendship();
    const host = await enrolledHost();
    const bob = (await (await machine("/v1/host/friends", host.credential)).json()).find((f: { handle: string }) => f.handle === "bob");
    expect(bob).toMatchObject({ input: "view", connect: "ask", keyboard: false, mouse: false });
    expect((await machine(`/v1/host/friends/${bob.id}/settings`, host.credential, "PUT", { keyboard: true, connect: "always" })).status).toBe(200);
    const after = (await (await machine("/v1/host/friends", host.credential)).json()).find((f: { handle: string }) => f.handle === "bob");
    expect(after).toMatchObject({ connect: "always", keyboard: true, mouse: false });
    expect((await machine(`/v1/host/friends/${bob.id}/settings`, host.credential, "PUT", { connect: "never" })).status).toBe(400);
    expect((await machine(`/v1/host/friends/${"0".repeat(8)}-0000-4000-8000-000000000000/settings`, host.credential, "PUT", { mouse: true })).status).toBe(404);
    // The signed-in owner sees the same row.
    expect(await (await call(`/v1/friends/${bob.id}/settings`, "alice")).json()).toMatchObject({ connect: "always", keyboard: true });
  });
});

describe("host presence for friends", () => {
  const PC = "00000000-0000-4000-8000-0000000000c1";
  it("lists a host only while it says it is sharing and tells the claiming friend where it is", async () => {
    await friendship();
    const host = await enrolledHost();
    const beat = (data?: unknown) => machine("/v1/host/heartbeat", host.credential, "POST", data);
    expect(await (await beat()).json()).toMatchObject({ sharing: false });
    expect(await (await call("/v1/friend-computers", "bob")).json()).toEqual([]);
    expect((await (await beat({ sharing: true, pc: PC, relay: "https://relay.example" })).json()).sharing).toBe(true);
    expect((await (await call("/v1/friend-computers", "bob")).json()).map((c: { id: string }) => c.id)).toEqual([host.computer]);
    // The friend also learns what the owner lets them do there.
    expect((await (await call("/v1/friend-computers", "bob")).json())[0]).toMatchObject({ connect: "ask", keyboard: false, mouse: false });
    await call("/v1/friends/bob/settings", "alice", "PUT", { connect: "always", mouse: true });
    expect((await (await call("/v1/friend-computers", "bob")).json())[0]).toMatchObject({ connect: "always", keyboard: false, mouse: true });
    await call("/v1/friends/bob/settings", "alice", "PUT", { connect: "ask", mouse: false });
    const made = await (await call("/v1/requests", "bob", "POST", { computer: host.computer, permissions: ["view"] })).json();
    expect((await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view"] })).status).toBe(200);
    const claimed = await (await call(`/v1/requests/${made.id}/claim`, "bob", "POST")).json();
    expect(claimed.host).toEqual({ pc: PC, relay: "https://relay.example", fingerprint: host.certificate_fp });
  });
  it("refuses a claim when the host stopped sharing and keeps the grant for later", async () => {
    await friendship();
    const host = await enrolledHost();
    const beat = (data?: unknown) => machine("/v1/host/heartbeat", host.credential, "POST", data);
    await beat({ sharing: true, pc: PC, relay: "https://relay.example" });
    const made = await (await call("/v1/requests", "bob", "POST", { computer: host.computer, permissions: ["view"] })).json();
    await call(`/v1/requests/${made.id}/approve`, "alice", "POST", { permissions: ["view"] });
    await beat({ sharing: false });
    expect(await (await call("/v1/friend-computers", "bob")).json()).toEqual([]);
    const refused = await call(`/v1/requests/${made.id}/claim`, "bob", "POST");
    expect([refused.status, (await refused.json()).error]).toEqual([409, "host_not_sharing"]);
    await beat({ sharing: true, pc: PC, relay: "https://relay.example" });
    expect((await call(`/v1/requests/${made.id}/claim`, "bob", "POST")).status).toBe(200);
  });
  it("rejects presence that is not a plain https origin or a lowercase id", async () => {
    const host = await enrolledHost();
    const beat = (data: unknown) => machine("/v1/host/heartbeat", host.credential, "POST", data);
    for (const bad of [
      { sharing: true, pc: PC, relay: "http://relay.example" },
      { sharing: true, pc: PC, relay: "https://relay.example/path" },
      { sharing: true, pc: PC, relay: "https://user:pass@relay.example" },
      { sharing: true, pc: PC, relay: "https://relay.example/?x=1" },
      { sharing: true, pc: "not-an-id", relay: "https://relay.example" },
      { sharing: true, relay: "https://relay.example" },
    ]) {
      expect((await beat(bad)).status).toBe(400);
    }
    expect(db.db.prepare("SELECT sharing FROM host_keys").get()!.sharing).toBe(0);
  });
});

// In-app sign up, sign in and recovery.
describe("in-app accounts", () => {
  const mail: string[] = [];
  const send = (async (_url: unknown, init: { body: string }) => {
    mail.push(JSON.parse(init.body).text as string);
    return new Response("{}");
  }) as unknown as typeof fetch;
  let mailEnv: Env;
  beforeEach(() => {
    mail.length = 0;
    mailEnv = { ...env, RESEND_API_KEY: "key", EMAIL_FROM: "Secpar <a@example.test>" };
  });
  const app = (route: string, body: unknown, ip = "1.1.1.1") =>
    handle(new Request(`${base}/v1/app/${route}`, { method: "POST", headers: { "content-type": "application/json", "cf-connecting-ip": ip }, body: JSON.stringify(body) }), mailEnv, send);
  const lastCode = () => /\b(\d{6})\b/.exec(mail.at(-1) ?? "")![1];
  const user = { email: "Friend@Example.com", password: "correct horse battery", handle: "Friend_One" };
  const me = (token: string) => handle(new Request(base + "/v1/me", { headers: { authorization: `Bearer ${token}` } }), env);
  async function signUp(ip = "1.1.1.1") {
    expect((await app("register", user, ip)).status).toBe(202);
    expect((await app("verify", { email: user.email, code: lastCode() }, ip)).status).toBe(200);
  }

  it("signs up with an emailed code, signs in and uses the session", async () => {
    await signUp();
    expect(mail).toHaveLength(1);
    expect(mail[0]).toContain("10 minutes");
    expect(mail[0]).not.toContain("http");
    const signIn = await app("sign-in", { email: "friend@example.com", password: user.password });
    expect(signIn.status).toBe(200);
    const body = await signIn.json();
    expect(body.token).toMatch(/^[a-f0-9]{64}$/);
    expect(body.user.handle).toBe("Friend_One");
    expect((await (await me(body.token)).json()).handle).toBe("Friend_One");
    expect((await handle(new Request(base + "/auth/logout", { method: "POST", headers: { authorization: `Bearer ${body.token}` } }), env)).status).toBe(204);
    expect((await me(body.token)).status).toBe(401);
  });
  it("on a self-hosted server with no email provider, writes the code to the server log", async () => {
    mailEnv = { ...env, MAIL_LOG: "1" };
    const logged: string[] = [];
    const spy = vi.spyOn(console, "log").mockImplementation((line: string) => { logged.push(line); });
    try {
      expect((await app("register", user)).status).toBe(202);
      expect(mail).toHaveLength(0);
      const code = /: (\d{6})$/.exec(logged.at(-1) ?? "")![1];
      expect((await app("verify", { email: user.email, code })).status).toBe(200);
    } finally {
      spy.mockRestore();
    }
  });
  it("signs in with the username instead of the email, in any letter case", async () => {
    await signUp();
    const byName = await app("sign-in", { email: "friend_one", password: user.password });
    expect(byName.status).toBe(200);
    const signedIn = await byName.json();
    expect(signedIn.user.handle).toBe("Friend_One");
    expect(signedIn.expires_at).toBe(253402300799);
    expect((await app("sign-in", { email: " Friend_One ", password: user.password }, "3.3.3.3")).status).toBe(200);
    expect((await app("sign-in", { email: "friend_one", password: "wrong password here" }, "4.4.4.4")).status).toBe(401);
    expect((await app("sign-in", { email: "nobody_here", password: user.password }, "4.4.4.5")).status).toBe(401);
    const bad = await app("sign-in", { email: "no spaces", password: user.password }, "4.4.4.6");
    expect([bad.status, (await bad.json()).error]).toEqual([400, "invalid_email"]);
  });
  it("does not sign in before the email is confirmed, or with a wrong password", async () => {
    await app("register", user);
    expect((await app("sign-in", { email: user.email, password: user.password })).status).toBe(401);
    expect((await app("verify", { email: user.email, code: lastCode() }, "2.2.2.2")).status).toBe(200);
    expect((await app("sign-in", { email: user.email, password: "wrong password here" })).status).toBe(401);
    expect((await app("sign-in", { email: "nobody@example.com", password: user.password })).status).toBe(401);
  });
  it("states the password and username rules in plain words", async () => {
    const short = await app("register", { ...user, password: "short" });
    expect([short.status, (await short.json()).error]).toEqual([400, "invalid_password"]);
    const name = await app("register", { ...user, handle: "no spaces" });
    expect([name.status, (await name.json()).error]).toEqual([400, "invalid_username"]);
    expect((await app("register", { ...user, email: "nope" })).status).toBe(400);
    expect(mail).toHaveLength(0);
  });
  it("refuses a taken username in any case and says nothing about emails", async () => {
    await signUp();
    const taken = await app("register", { email: "other@example.com", password: user.password, handle: "friend_one" });
    expect([taken.status, (await taken.json()).error]).toEqual([409, "username_taken"]);
    const again = await app("register", { ...user, handle: "Someone_Else" });
    expect(again.status).toBe(202);
    expect(mail).toHaveLength(1);
  });
  it("takes a wrong code five times and then stops", async () => {
    await app("register", user);
    const real = lastCode();
    const wrong = real === "000000" ? "111111" : "000000";
    for (let i = 0; i < 5; i++) expect((await app("verify", { email: user.email, code: wrong })).status).toBe(400);
    expect((await app("verify", { email: user.email, code: real })).status).toBe(429);
  });
  it("lets a code work once, replaces it when a new one is asked for, and expires it", async () => {
    await app("register", user);
    const first = lastCode();
    expect((await app("resend", { email: user.email })).status).toBe(202);
    const second = lastCode();
    if (first !== second) expect((await app("verify", { email: user.email, code: first })).status).toBe(400);
    expect((await app("verify", { email: user.email, code: second })).status).toBe(200);
    expect((await app("verify", { email: user.email, code: second })).status).toBe(400);
    db.db.exec("DELETE FROM email_tokens");
    await app("forgot", { email: user.email }, "4.4.4.4");
    db.db.exec("UPDATE email_tokens SET expires=1");
    expect((await app("reset", { email: user.email, code: lastCode(), password: "another long password" }, "4.4.4.5")).status).toBe(400);
  });
  it("resets a password with a code, signs every session out and keeps the code single use", async () => {
    await signUp();
    const old = (await (await app("sign-in", { email: user.email, password: user.password })).json()).token;
    expect((await app("forgot", { email: user.email })).status).toBe(202);
    const code = lastCode();
    expect((await app("reset", { email: user.email, code, password: "short" })).status).toBe(400);
    expect((await app("reset", { email: user.email, code, password: "a brand new password" })).status).toBe(200);
    expect((await app("reset", { email: user.email, code, password: "a brand new password" }, "5.5.5.5")).status).toBe(400);
    expect((await me(old)).status).toBe(401);
    expect((await app("sign-in", { email: user.email, password: user.password }, "5.5.5.6")).status).toBe(401);
    expect((await app("sign-in", { email: user.email, password: "a brand new password" }, "5.5.5.7")).status).toBe(200);
  });
  it("answers a forgot request for an unknown email like any other and sends nothing", async () => {
    const r = await app("forgot", { email: "ghost@example.com" });
    expect([r.status, await r.json()]).toEqual([202, { sent: true }]);
    expect(mail).toHaveLength(0);
  });
  it("sends at most three emails an hour to one address", async () => {
    await app("register", user, "3.3.3.1");
    expect((await app("resend", { email: user.email }, "3.3.3.2")).status).toBe(202);
    expect((await app("resend", { email: user.email }, "3.3.3.3")).status).toBe(202);
    expect(mail).toHaveLength(3);
    expect((await app("resend", { email: user.email }, "3.3.3.4")).status).toBe(429);
  });
  it("is closed while email is not set up, and accepts only POST with JSON", async () => {
    mailEnv = { ...env };
    expect((await app("register", user)).status).toBe(503);
    expect((await handle(new Request(`${base}/v1/app/sign-in`), mailEnv, send)).status).toBe(405);
    const text = await handle(new Request(`${base}/v1/app/sign-in`, { method: "POST", body: "email=a" }), mailEnv, send);
    expect(text.status).toBe(400);
  });
  it("tells the owner about each new sign-in, naming the device", async () => {
    await signUp();
    const r = await app("sign-in", { email: user.email, password: user.password, device: "Living room PC" });
    expect(r.status).toBe(200);
    expect(mail.at(-1)).toContain("Living room PC");
    expect(mail.at(-1)).toContain("reset your password");
  });
  it("ends an emailed code after five wrong tries, even across addresses", async () => {
    await app("register", user);
    const real = lastCode();
    const wrong = real === "000000" ? "111111" : "000000";
    for (let i = 0; i < 5; i++) expect((await app("verify", { email: user.email, code: wrong }, `6.6.6.${i}`)).status).toBe(400);
    db.db.exec("DELETE FROM rate_limits");
    expect((await app("verify", { email: user.email, code: real }, "6.6.7.1")).status).toBe(400);
  });

  describe("two-step sign-in", () => {
    const fromBase32 = (s: string) => {
      const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
      let bits = 0, value = 0;
      const out: number[] = [];
      for (const c of s) { value = (value << 5) | A.indexOf(c); bits += 5; if (bits >= 8) { out.push((value >>> (bits - 8)) & 255); bits -= 8; } }
      return new Uint8Array(out);
    };
    const step = () => Math.floor(Date.now() / 30000);
    const signedIn = async (ip = "7.7.7.1") => (await (await app("sign-in", { email: user.email, password: user.password }, ip)).json()).token as string;
    const as = (token: string, path: string, data?: unknown, method = "POST") =>
      handle(new Request(base + path, { method, headers: { authorization: `Bearer ${token}`, "content-type": "application/json" }, body: data === undefined ? undefined : JSON.stringify(data) }), mailEnv, send);
    async function turnOn() {
      await signUp();
      const token = await signedIn();
      const setup = await (await as(token, "/v1/me/two-step/setup")).json();
      expect(setup.uri).toMatch(/^otpauth:\/\/totp\/Secpar%3AFriend_One\?secret=[A-Z2-7]+&issuer=Secpar/);
      const secret = fromBase32(setup.secret);
      expect((await as(token, "/v1/me/two-step/enable", { code: "000000" === (await totp(secret, step())) ? "111111" : "000000" })).status).toBe(400);
      const on = await as(token, "/v1/me/two-step/enable", { code: await totp(secret, step()) });
      expect(on.status).toBe(200);
      const { backup_codes } = await on.json();
      expect(backup_codes).toHaveLength(10);
      expect(backup_codes[0]).toMatch(/^[a-z2-9]{5}-[a-z2-9]{5}$/);
      return { token, secret, backup: backup_codes as string[] };
    }
    it("is off by default and shows as on once the authenticator code works", async () => {
      await signUp();
      const token = await signedIn();
      expect(await (await as(token, "/v1/me/security", undefined, "GET")).json()).toEqual({ two_step: false, backup_codes: 0 });
      expect((await as(token, "/v1/me/two-step/enable", { code: "123456" })).status).toBe(409);
    });
    it("asks for a code after the password, and takes an authenticator code once", async () => {
      const { secret } = await turnOn();
      const first = await app("sign-in", { email: user.email, password: user.password, device: "Laptop" }, "7.7.7.2");
      expect(first.status).toBe(401);
      const waiting = await first.json();
      expect(waiting.error).toBe("two_step_required");
      expect(waiting.token).toBeUndefined();
      // The code that turned it on was used up, so wait for the next step's code.
      db.db.exec("UPDATE two_step SET last_step=last_step-2");
      const code = await totp(secret, step());
      const done = await app("two-step", { ticket: waiting.ticket, code }, "7.7.7.2");
      expect(done.status).toBe(200);
      expect((await done.json()).token).toMatch(/^[a-f0-9]{64}$/);
      expect(mail.at(-1)).toContain("Laptop");
      // The ticket and the code are both spent.
      expect((await app("two-step", { ticket: waiting.ticket, code }, "7.7.7.3")).status).toBe(401);
      const second = await (await app("sign-in", { email: user.email, password: user.password }, "7.7.7.4")).json();
      expect((await app("two-step", { ticket: second.ticket, code }, "7.7.7.4")).status).toBe(400);
    });
    it("takes each backup code once and ends a sign-in after five wrong codes", async () => {
      const { backup } = await turnOn();
      const ticket = async (ip: string) => (await (await app("sign-in", { email: user.email, password: user.password }, ip)).json()).ticket;
      const t1 = await ticket("8.8.8.1");
      expect((await app("two-step", { ticket: t1, code: backup[0].toUpperCase().replace("-", " ") }, "8.8.8.1")).status).toBe(200);
      const t2 = await ticket("8.8.8.2");
      expect((await app("two-step", { ticket: t2, code: backup[0] }, "8.8.8.2")).status).toBe(400);
      for (let i = 0; i < 4; i++) await app("two-step", { ticket: t2, code: "zzzzz-zzzzz" }, `8.8.9.${i}`);
      db.db.exec("DELETE FROM rate_limits");
      expect((await app("two-step", { ticket: t2, code: backup[1] }, "8.8.8.3")).status).toBe(401);
    });
    it("turns off or renews backup codes only with a current code", async () => {
      const { token, backup } = await turnOn();
      expect(await (await as(token, "/v1/me/security", undefined, "GET")).json()).toEqual({ two_step: true, backup_codes: 10 });
      expect((await as(token, "/v1/me/two-step/setup")).status).toBe(409);
      expect((await as(token, "/v1/me/two-step/disable", { code: "aaaaa-aaaaa" })).status).toBe(400);
      const renewed = await (await as(token, "/v1/me/two-step/backup-codes", { code: backup[0] })).json();
      expect(renewed.backup_codes).toHaveLength(10);
      expect((await as(token, "/v1/me/two-step/disable", { code: backup[1] })).status).toBe(400);
      expect((await as(token, "/v1/me/two-step/disable", { code: renewed.backup_codes[0] })).status).toBe(200);
      expect((await app("sign-in", { email: user.email, password: user.password }, "9.9.9.1")).status).toBe(200);
    });
    it("survives a password reset, which still needs the second step afterwards", async () => {
      await turnOn();
      await app("forgot", { email: user.email }, "9.9.9.2");
      expect((await app("reset", { email: user.email, code: lastCode(), password: "a brand new password" }, "9.9.9.2")).status).toBe(200);
      const r = await app("sign-in", { email: user.email, password: "a brand new password" }, "9.9.9.3");
      expect((await r.json()).error).toBe("two_step_required");
    });
  });
});

describe("account trust epoch", () => {
  it("rises with sign out everywhere and reaches the account's computers", async () => {
    const host = await enrolledHost();
    const epoch = async () => (await (await machine("/v1/host/heartbeat", host.credential, "POST")).json()).trust_epoch;
    expect(await epoch()).toBe(0);
    const out = await call("/v1/me/sign-out-everywhere", "alice", "POST");
    expect(out.status).toBe(200);
    expect((await call("/v1/me", "alice")).status).toBe(401);
    expect((await call("/v1/me", "bob")).status).toBe(200);
    expect(await epoch()).toBe(1);
  });
  it("rises with a password reset", async () => {
    const mail: string[] = [];
    const send = (async (_u: unknown, init: { body: string }) => { mail.push(JSON.parse(init.body).text); return new Response("{}"); }) as unknown as typeof fetch;
    const mailEnv = { ...env, RESEND_API_KEY: "key", EMAIL_FROM: "Secpar <a@example.test>" };
    const app = (route: string, body: unknown) => handle(new Request(`${base}/v1/app/${route}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) }), mailEnv, send);
    db.db.exec("INSERT INTO password_accounts(user_id,email,password_hash,verified,created) VALUES('alice','alice@example.test','x',1,0)");
    const host = await enrolledHost();
    await app("forgot", { email: "alice@example.test" });
    const code = /\b(\d{6})\b/.exec(mail.at(-1)!)![1];
    expect((await app("reset", { email: "alice@example.test", code, password: "a brand new password" })).status).toBe(200);
    expect((await (await machine("/v1/host/heartbeat", host.credential, "POST")).json()).trust_epoch).toBe(1);
  });
});

describe("linked devices", () => {
  const laptop = "d".repeat(64);
  async function pairedLaptop() {
    db.db.prepare("INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)").run(await hash(laptop), "alice", Math.floor(Date.now() / 1000) + 3600);
    const host = await enrolledHost();
    const as = { authorization: `Bearer ${laptop}` };
    const r = await call("/v1/owner-pairings", null, "POST", { computer: host.computer, device: "Old laptop" }, as);
    expect(r.status).toBe(201);
    const pair = (await r.json()).id as string;
    await machine("/v1/host/owner-pairings", host.credential);
    const link = `secpar://pair?n=Fixture&h=192.168.1.2&p=48999&fp=${host.certificate_fp}&t=one-use`;
    expect((await machine(`/v1/host/owner-pairings/${pair}`, host.credential, "POST", { link })).status).toBe(200);
    expect((await call(`/v1/owner-pairings/${pair}`, null, "GET", undefined, as)).status).toBe(200);
    return { host, pair, as };
  }
  it("lists this device first, the others with the computers they paired with", async () => {
    const { host } = await pairedLaptop();
    const list = await (await call("/v1/me/devices")).json();
    expect(list.devices).toHaveLength(2);
    expect(list.devices[0]).toMatchObject({ current: true, computers: [] });
    expect(list.devices[1]).toMatchObject({ current: false, name: "Old laptop", computers: [{ id: host.computer }] });
    expect(list.devices[1].id).toMatch(/^[a-f0-9]{32}$/);
    expect(list.history.map((h: { event: string }) => h.event)).toContain("paired");
    expect(JSON.stringify(list)).not.toContain(await hash(laptop));
    expect((await (await call("/v1/me/devices", "bob")).json()).devices).toHaveLength(1);
  });
  it("removing a device signs it out and tells the computers it paired with", async () => {
    const { host, pair, as } = await pairedLaptop();
    const list = await (await call("/v1/me/devices")).json();
    const old = list.devices.find((d: { current: boolean }) => !d.current).id;
    const me = list.devices.find((d: { current: boolean }) => d.current).id;
    expect((await call(`/v1/me/devices/${old}`, "bob", "DELETE")).status).toBe(404);
    expect((await call(`/v1/me/devices/${me}`, "alice", "DELETE")).status).toBe(409);
    const before = await (await machine("/v1/host/heartbeat", host.credential, "POST")).json();
    expect(before.removed_pairings).toEqual([]);
    expect((await call(`/v1/me/devices/${old}`, "alice", "DELETE")).status).toBe(200);
    expect((await call("/v1/me", null, "GET", undefined, as)).status).toBe(401);
    expect((await call("/v1/owner-pairings", null, "POST", { computer: host.computer, device: "Old laptop" }, as)).status).toBe(401);
    const beat = await (await machine("/v1/host/heartbeat", host.credential, "POST")).json();
    expect(beat.removed_pairings).toEqual([pair]);
    expect(beat.removed_devices).toEqual(["Old laptop"]);
    const after = await (await call("/v1/me/devices")).json();
    expect(after.devices).toHaveLength(1);
    expect(after.history[0]).toMatchObject({ device: "Old laptop", event: "removed" });
    expect((await call("/v1/me")).status).toBe(200);
  });
  it("removing a computer that is gone takes it off the list and signs its app out", async () => {
    const { host, pair, as } = await pairedLaptop();
    // The laptop hosted too: the account knows it as a computer under the same name.
    const laptop = crypto.randomUUID();
    db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(laptop, "alice", "OLD LAPTOP", "windows", 1);
    db.db.prepare("INSERT INTO owner_pairings(id,computer,owner,requester_hash,host_key_hash,certificate_fp,device_name,expires,sealed) SELECT ?,?,owner,requester_hash,host_key_hash,certificate_fp,device_name,expires,sealed FROM owner_pairings LIMIT 1").run(crypto.randomUUID(), laptop);
    expect((await call(`/v1/computers/${laptop}`, "bob", "DELETE")).status).toBe(404);
    const r = await call(`/v1/computers/${laptop}`, "alice", "DELETE");
    expect(r.status).toBe(200);
    expect(await r.json()).toEqual({ removed: true, signed_out: 1 });
    const list = await (await call("/v1/computers")).json();
    expect(list.map((c: { id: string }) => c.id)).toEqual([host.computer]);
    expect((await call("/v1/me", null, "GET", undefined, as)).status).toBe(401);
    expect((await call("/v1/me")).status).toBe(200);
    // The computers the laptop paired with forget it.
    expect((await (await machine("/v1/host/heartbeat", host.credential, "POST")).json()).removed_pairings).toEqual([pair]);
    // A computer that shares its name with another one (an old entry after a reinstall) signs nobody out.
    const fresh = await pairedLaptop();
    const old = crypto.randomUUID(), again = crypto.randomUUID();
    db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(old, "alice", "Old laptop", "windows", 1);
    db.db.prepare("INSERT INTO computers(id,owner,name,platform,created) VALUES(?,?,?,?,?)").run(again, "alice", "old laptop", "windows", 2);
    expect(await (await call(`/v1/computers/${old}`, "alice", "DELETE")).json()).toEqual({ removed: true, signed_out: 0 });
    expect((await call("/v1/me", null, "GET", undefined, fresh.as)).status).toBe(200);
    db.db.prepare("DELETE FROM computers WHERE id=?").run(again);
    // Removing the computer this app runs on never signs this app out.
    const own = await call(`/v1/computers/${host.computer}`, "alice", "DELETE");
    expect(own.status).toBe(200);
    expect((await call("/v1/me")).status).toBe(200);
    expect(await (await call("/v1/computers")).json()).toEqual([]);
    expect((await call(`/v1/computers/${host.computer}`, "alice", "DELETE")).status).toBe(404);
  });
  it("Remove on a computer's own list signs that device out of the account too", async () => {
    const { host, pair, as } = await pairedLaptop();
    expect(await (await machine("/v1/host/devices/remove", host.credential, "POST", { pairing: pair, name: "whatever" })).json()).toEqual({ signed_out: 1 });
    expect((await call("/v1/me", null, "GET", undefined, as)).status).toBe(401);
    expect((await call("/v1/me")).status).toBe(200);
    const beat = await (await machine("/v1/host/heartbeat", host.credential, "POST")).json();
    expect([beat.removed_pairings, beat.removed_devices]).toEqual([[pair], ["Old laptop"]]);
    expect((await machine("/v1/host/devices/remove", host.credential, "POST", { pairing: pair })).status).toBe(200);
  });
  it("finds an older device by name, and apps keep their session's name current", async () => {
    const host = await enrolledHost();
    const older = "9".repeat(64);
    db.db.prepare("INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)").run(await hash(older), "alice", Math.floor(Date.now() / 1000) + 3600);
    const as = { authorization: `Bearer ${older}`, "x-secpar-device": encodeURIComponent("Mac mini é"), "x-secpar-platform": "macos" };
    expect((await call("/v1/me", null, "GET", undefined, as)).status).toBe(200);
    const listed = (await (await call("/v1/me/devices")).json()).devices.find((d: { current: boolean }) => !d.current);
    expect(listed).toMatchObject({ name: "Mac mini é", platform: "macos" });
    // Bob's device of the same name is not Alice's to remove.
    expect(await (await machine("/v1/host/devices/remove", host.credential, "POST", { name: "mac MINI é" })).json()).toEqual({ signed_out: 1 });
    expect((await call("/v1/me", null, "GET", undefined, as)).status).toBe(401);
    expect((await call("/v1/me", "bob")).status).toBe(200);
  });
  it("removing a device with no name leaves no nameless history line", async () => {
    const older = "8".repeat(64), id = "a".repeat(32);
    db.db.prepare("INSERT INTO sessions(hash,user_id,expires,id) VALUES(?,?,?,?)").run(await hash(older), "alice", Math.floor(Date.now() / 1000) + 3600, id);
    expect((await call(`/v1/me/devices/${id}`, "alice", "DELETE")).status).toBe(200);
    db.db.prepare("INSERT INTO device_history(user_id,session,device,platform,event,computer,at) VALUES(?,?,?,?,?,?,?)").run("alice", id, "", "", "removed", "", Math.floor(Date.now() / 1000));
    const history = (await (await call("/v1/me/devices")).json()).history;
    expect(history.filter((h: { device: string }) => !h.device)).toEqual([]);
  });
  it("signing out unpairs that device too", async () => {
    const { host, pair, as } = await pairedLaptop();
    expect((await call("/auth/logout", null, "POST", undefined, as)).status).toBe(204);
    const beat = await (await machine("/v1/host/heartbeat", host.credential, "POST")).json();
    expect(beat.removed_pairings).toEqual([pair]);
    expect(beat.removed_devices).toEqual([]);
    const history = (await (await call("/v1/me/devices")).json()).history;
    expect(history[0]).toMatchObject({ device: "Old laptop", event: "signed_out" });
  });
});

// Secpar 4 devices. Disposable, publicly committed certificates and keys.
const deviceFiles = (n: string) => ({
  certificate: readFileSync(new URL(`./fixtures/device-${n}-cert.pem`, import.meta.url), "utf8"),
  key: readFileSync(new URL(`./fixtures/device-${n}-key.pem`, import.meta.url), "utf8"),
});
async function deviceFingerprint(certificate: string) {
  const encoded = certificate.replace(/-----[^-]+-----/g, "").replace(/\s/g, "");
  return Buffer.from(await crypto.subtle.digest("SHA-256", Buffer.from(encoded, "base64"))).toString("hex");
}
async function deviceProof(n: string, challenge: string, actor: string, changes: Record<string, unknown> = {}, signer = n) {
  const { certificate } = deviceFiles(n);
  return new SignJWT({ purpose: "secpar-device", challenge, fingerprint: await deviceFingerprint(certificate), name: `Device ${n}`, platform: "windows", hosts: false, ...changes })
    .setProtectedHeader({ alg: "ES256", typ: "secpar-device+jwt" })
    .setIssuer("secpar-device").setSubject(actor).setAudience(base).setIssuedAt().setExpirationTime("60s")
    .sign(await importPKCS8(deviceFiles(signer).key, "ES256"));
}
async function enrol(n: string, actor: keyof typeof tokens = "alice", changes: Record<string, unknown> = {}) {
  const started = await call("/v1/devices/challenge", actor, "POST");
  expect(started.status).toBe(201);
  const { challenge } = (await started.json()) as { challenge: string };
  return call("/v1/devices", actor, "POST", { certificate: deviceFiles(n).certificate, proof: await deviceProof(n, challenge, actor, changes) });
}
async function devices(actor: keyof typeof tokens = "alice") {
  return ((await (await call("/v1/devices", actor)).json()) as { devices: { id: string; fingerprint: string; name: string; hosts: boolean }[] }).devices;
}
async function accessList(id: string, actor: keyof typeof tokens = "alice") {
  const response = await call(`/v1/devices/${id}/access`, actor);
  expect(response.status).toBe(200);
  const { access } = (await response.json()) as { access: string };
  const jwks = (await (await call("/.well-known/jwks.json", null)).json()) as { keys: Record<string, unknown>[] };
  const { payload, protectedHeader } = await jwtVerify(access, await importJWK(jwks.keys[0], "ES256"), { issuer: base, audience: "secpar-host" });
  expect(protectedHeader.typ).toBe("secpar-access+jwt");
  return payload as { sub: string; exp: number; iat: number; owner: string; devices: { fingerprint: string }[]; guests: { fingerprint: string; handle: string; trusted: boolean; keyboard: boolean; mouse: boolean }[] };
}

describe("Secpar 4 devices", () => {
  it("enrols a device with proof of its key, and the same device again stays one device", async () => {
    const first = await enrol("a");
    expect(first.status).toBe(201);
    const again = await enrol("a", "alice", { name: "Renamed" });
    expect(again.status).toBe(200);
    const list = await devices();
    expect(list).toHaveLength(1);
    expect(list[0].name).toBe("Renamed");
    expect(list[0].fingerprint).toBe(await deviceFingerprint(deviceFiles("a").certificate));
  });

  it("needs a session, the certificate's own key and a fresh challenge from the same account", async () => {
    expect((await call("/v1/devices", null)).status).toBe(401);
    const { challenge } = (await (await call("/v1/devices/challenge", "alice", "POST")).json()) as { challenge: string };
    const certificate = deviceFiles("a").certificate;
    // Signed by another device's key.
    expect((await call("/v1/devices", "alice", "POST", { certificate, proof: await deviceProof("a", challenge, "alice", {}, "b") })).status).toBe(403);
    // Bob cannot use Alice's challenge.
    expect((await call("/v1/devices", "bob", "POST", { certificate, proof: await deviceProof("a", challenge, "bob") })).status).toBe(409);
    // The real proof works once, and a replay does nothing.
    const proof = await deviceProof("a", challenge, "alice");
    expect((await call("/v1/devices", "alice", "POST", { certificate, proof })).status).toBe(201);
    expect((await call("/v1/devices", "alice", "POST", { certificate, proof })).status).toBe(409);
    expect(await devices()).toHaveLength(1);
  });

  it("does not let another account take over a device, and rejects details it cannot use", async () => {
    expect((await enrol("a")).status).toBe(201);
    expect((await enrol("a", "bob")).status).toBe(409);
    expect(await devices("bob")).toHaveLength(0);
    expect((await enrol("b", "alice", { platform: "macos" })).status).toBe(400);
    expect((await enrol("b", "alice", { platform: "android", hosts: true })).status).toBe(400);
    expect((await enrol("b", "alice", { name: "" })).status).toBe(400);
  });

  it("lists and removes only the caller's devices", async () => {
    await enrol("a");
    await enrol("b", "bob");
    const [mine] = await devices();
    expect((await call(`/v1/devices/${mine.id}`, "bob", "DELETE")).status).toBe(404);
    expect((await call(`/v1/devices/${mine.id}`, "alice", "DELETE")).status).toBe(204);
    expect(await devices()).toHaveLength(0);
    expect(await devices("bob")).toHaveLength(1);
  });

  it("signs an access list for a hosting device with the owner's other devices and friends' devices", async () => {
    await enrol("a", "alice", { hosts: true });
    await enrol("b", "alice", { name: "Phone", platform: "android" });
    await enrol("c", "bob");
    const host = (await devices()).find((d) => d.hosts)!;
    let list = await accessList(host.id);
    expect(list.sub).toBe(host.fingerprint);
    expect(list.owner).toBe("alice");
    expect(list.exp - list.iat).toBe(7 * 24 * 3600);
    expect(list.devices.map((d) => d.fingerprint)).toEqual([await deviceFingerprint(deviceFiles("b").certificate)]);
    // Bob is not a friend yet.
    expect(list.guests).toEqual([]);
    await friendship();
    list = await accessList(host.id);
    expect(list.guests).toHaveLength(1);
    expect(list.guests[0]).toMatchObject({ handle: "bob", trusted: false, keyboard: false, mouse: false });
    // Alice trusts Bob and allows the keyboard.
    expect((await call("/v1/friends/bob/settings", "alice", "PUT", { connect: "always", keyboard: true })).status).toBeLessThan(300);
    list = await accessList(host.id);
    expect(list.guests[0]).toMatchObject({ trusted: true, keyboard: true, mouse: false });
  });

  it("gives no access list to a device that does not host, to another account, or for a blocked friend", async () => {
    await enrol("a", "alice", { hosts: true });
    await enrol("b", "alice");
    await enrol("c", "bob");
    const all = await devices();
    const host = all.find((d) => d.hosts)!, other = all.find((d) => !d.hosts)!;
    expect((await call(`/v1/devices/${other.id}/access`, "alice")).status).toBe(404);
    expect((await call(`/v1/devices/${host.id}/access`, "bob")).status).toBe(404);
    await friendship();
    expect((await accessList(host.id)).guests).toHaveLength(1);
    expect((await call("/v1/blocks/bob", "alice", "PUT")).status).toBeLessThan(300);
    expect((await accessList(host.id)).guests).toEqual([]);
  });

  it("drops a removed device from the next access list", async () => {
    await enrol("a", "alice", { hosts: true });
    await enrol("b", "alice");
    const all = await devices();
    const host = all.find((d) => d.hosts)!, other = all.find((d) => !d.hosts)!;
    expect((await accessList(host.id)).devices).toHaveLength(1);
    expect((await call(`/v1/devices/${other.id}`, "alice", "DELETE")).status).toBe(204);
    expect((await accessList(host.id)).devices).toEqual([]);
  });
});

describe("Secpar 4 access list with the device's own key", () => {
  async function request(n: string, changes: Record<string, unknown> = {}, signer = n, typ = "secpar-device-request+jwt") {
    const { certificate } = deviceFiles(n);
    const fingerprint = await deviceFingerprint(certificate);
    const proof = await new SignJWT({ purpose: "secpar-access", ...changes })
      .setProtectedHeader({ alg: "ES256", typ })
      .setIssuer("secpar-device").setSubject(fingerprint).setAudience(base).setIssuedAt().setExpirationTime("60s")
      .sign(await importPKCS8(deviceFiles(signer).key, "ES256"));
    return call("/v1/device/access", null, "POST", { certificate, proof });
  }

  it("gives a hosting device its list without a session, and the same list the owner sees", async () => {
    await enrol("a", "alice", { hosts: true });
    await enrol("b", "alice");
    const time = await call("/v1/device/time", null);
    expect(Math.abs(((await time.json()) as { now: number }).now - Date.now() / 1000)).toBeLessThan(5);
    const response = await request("a");
    expect(response.status).toBe(200);
    const { access } = (await response.json()) as { access: string };
    const jwks = (await (await call("/.well-known/jwks.json", null)).json()) as { keys: Record<string, unknown>[] };
    const { payload } = await jwtVerify(access, await importJWK(jwks.keys[0], "ES256"), { issuer: base, audience: "secpar-host" });
    expect(payload.sub).toBe(await deviceFingerprint(deviceFiles("a").certificate));
    expect((payload.devices as { fingerprint: string }[]).map((d) => d.fingerprint)).toEqual([await deviceFingerprint(deviceFiles("b").certificate)]);
  });

  it("records where a hosting device says it can be reached, for the owner only", async () => {
    await enrol("a", "alice", { hosts: true });
    type Listed = { online: boolean; reach: { port: number; addresses: string[] } | null };
    const listed = async () => ((await (await call("/v1/devices", "alice")).json()) as { devices: Listed[] }).devices[0];
    expect(await listed()).toMatchObject({ online: false, reach: null });
    const reach = { port: 47400, addresses: ["192.168.1.20", "fd00::20"] };
    expect((await request("a", { reach })).status).toBe(200);
    expect(await listed()).toMatchObject({ online: true, reach });
    // The signed list for hosts says nothing about addresses.
    const { access } = (await (await request("a", { reach })).json()) as { access: string };
    expect(Buffer.from(access.split(".")[1], "base64url").toString()).not.toContain("192.168.1.20");
    // A report that is not a port and literal addresses is not kept, and the device shows as offline.
    for (const bad of [{ port: 0, addresses: ["192.168.1.20"] }, { port: 47400, addresses: ["example.com"] }, { port: 47400, addresses: [] }, { port: 47400, addresses: Array(9).fill("10.0.0.1") }]) {
      expect((await request("a", { reach: bad })).status).toBe(200);
      expect(await listed()).toMatchObject({ online: false, reach: null });
    }
    // A report that is too old no longer counts.
    expect((await request("a", { reach })).status).toBe(200);
    db.db.prepare("UPDATE devices SET reach_seen=reach_seen-1201").run();
    expect(await listed()).toMatchObject({ online: false, reach: null });
  });

  it("refuses another key, another purpose, an enrolment token, and devices that do not host or are gone", async () => {
    await enrol("a", "alice", { hosts: true });
    await enrol("b", "alice");
    // Device b's key cannot ask for device a's list.
    expect((await request("a", {}, "b")).status).toBe(403);
    expect((await request("a", { purpose: "secpar-device" })).status).toBe(403);
    expect((await request("a", {}, "a", "secpar-device+jwt")).status).toBe(403);
    // Not hosting, and never enrolled.
    expect((await request("b")).status).toBe(404);
    expect((await request("c")).status).toBe(404);
    // Removed from the account.
    const host = (await devices()).find((d) => d.hosts)!;
    expect((await request("a")).status).toBe(200);
    expect((await call(`/v1/devices/${host.id}`, "alice", "DELETE")).status).toBe(204);
    expect((await request("a")).status).toBe(404);
  });
});

describe("profile photos", () => {
  // A 32x32 PNG header is all the service reads; the bytes after it are kept as sent.
  function png(width = 32, height = 32, size = 200) {
    const b = new Uint8Array(size);
    b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
    new DataView(b.buffer).setUint32(16, width);
    new DataView(b.buffer).setUint32(20, height);
    return b;
  }
  function jpeg(width = 64, height = 48) {
    // SOI, an APP0 segment, then a baseline frame header.
    return new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, height >> 8, height & 255, width >> 8, width & 255, 1, 1, 0x11, 0, 0xff, 0xd9]);
  }
  async function upload(actor: keyof typeof tokens, bytes: Uint8Array, type = "image/png") {
    return handle(new Request(base + "/v1/me/avatar", { method: "PUT", headers: { authorization: `Bearer ${tokens[actor]}`, "content-type": type }, body: bytes }), env);
  }
  it("reads the size of PNG, JPEG and WebP and refuses anything else", () => {
    expect(sniff(png(40, 30))).toEqual({ type: "image/png", width: 40, height: 30 });
    expect(sniff(jpeg(64, 48))).toEqual({ type: "image/jpeg", width: 64, height: 48 });
    const webp = new Uint8Array(40);
    webp.set(new TextEncoder().encode("RIFF\0\0\0\0WEBPVP8X"));
    webp.set([127, 0, 0, 63, 0, 0], 24);
    expect(sniff(webp)).toEqual({ type: "image/webp", width: 128, height: 64 });
    expect(sniff(new TextEncoder().encode("<svg xmlns='http://www.w3.org/2000/svg'/>"))).toBeNull();
    expect(sniff(new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61]))).toBeNull();
  });
  it("keeps one photo per account, shows its version in every list and serves it to friends", async () => {
    await friendship();
    const put = await upload("alice", png());
    expect(put.status).toBe(200);
    const { avatar } = await put.json();
    expect(avatar).toMatch(/^[a-f0-9]{12}$/);
    expect((await (await call("/v1/me")).json()).avatar).toBe(avatar);
    const friends = await (await call("/v1/friends", "bob")).json();
    expect(friends.find((f: { handle: string }) => f.handle === "alice").avatar).toBe(avatar);
    const got = await call(`/v1/avatars/alice/${avatar}`, "bob");
    expect(got.status).toBe(200);
    expect(got.headers.get("content-type")).toBe("image/png");
    expect(got.headers.get("cache-control")).toContain("immutable");
    expect(new Uint8Array(await got.arrayBuffer())).toEqual(png());
    // A new photo has a new version; the old address stops working.
    const next = (await (await upload("alice", jpeg(), "image/jpeg")).json()).avatar;
    expect(next).not.toBe(avatar);
    expect((await call(`/v1/avatars/alice/${avatar}`, "bob")).status).toBe(404);
    expect((await call(`/v1/avatars/alice/${next}`, "bob")).headers.get("content-type")).toBe("image/jpeg");
  });
  it("removes a photo and hides it from strangers and across blocks", async () => {
    const avatar = (await (await upload("alice", png())).json()).avatar;
    expect((await call(`/v1/avatars/alice/${avatar}`, "alice")).status).toBe(200);
    expect((await call(`/v1/avatars/alice/${avatar}`, "mallory")).status).toBe(404);
    expect((await call(`/v1/avatars/alice/${avatar}`, null)).status).toBe(401);
    await call("/v1/me/visibility", "alice", "PUT", { visible: true });
    expect((await call(`/v1/avatars/alice/${avatar}`, "mallory")).status).toBe(200);
    const found = await (await call("/v1/directory?q=ali", "mallory")).json();
    expect(found[0].avatar).toBe(avatar);
    await call("/v1/blocks/mallory", "alice", "PUT");
    expect((await call(`/v1/avatars/alice/${avatar}`, "mallory")).status).toBe(404);
    expect((await call("/v1/me/avatar", "alice", "DELETE")).status).toBe(200);
    expect((await (await call("/v1/me")).json()).avatar).toBeNull();
    expect((await call(`/v1/avatars/alice/${avatar}`, "alice")).status).toBe(404);
  });
  it("refuses large, tiny, mislabelled and non-image uploads", async () => {
    expect((await upload("alice", png(32, 32, 256 * 1024 + 1))).status).toBe(413);
    expect((await upload("alice", png(8, 8))).status).toBe(400);
    expect((await upload("alice", png(4096, 4096))).status).toBe(400);
    expect((await upload("alice", png(), "image/jpeg")).status).toBe(415);
    expect((await upload("alice", new TextEncoder().encode("<svg/>"), "image/svg+xml")).status).toBe(415);
    expect((await (await call("/v1/me")).json()).avatar).toBeNull();
  });
  it("names the guest's and owner's photos on connection requests and friends' computers", async () => {
    await friendship();
    const host = await computer();
    const bob = (await (await upload("bob", png())).json()).avatar;
    const alice = (await (await upload("alice", jpeg(), "image/jpeg")).json()).avatar;
    await invitation(host);
    const rows = await (await call("/v1/requests", "alice")).json();
    expect(rows[0].guest_avatar).toBe(bob);
    expect(rows[0].owner_avatar).toBe(alice);
    db.db.prepare("UPDATE host_keys SET sharing=1").run();
    const shared = await (await call("/v1/friend-computers", "bob")).json();
    expect(shared[0].owner_avatar).toBe(alice);
  });
});
