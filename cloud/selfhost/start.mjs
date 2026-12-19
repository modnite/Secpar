// Starts a self-hosted Secpar server: the account service and the relay, each under workerd
// (wrangler dev), behind one small router on port 8787. Everything it keeps lives in $SECPAR_DATA.
// Settings come from the environment; see docs/self-hosting.md.
import { spawn, spawnSync } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync, chmodSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import { join } from "node:path";

const data = process.env.SECPAR_DATA ?? "/data";
const state = join(data, "state");
mkdirSync(state, { recursive: true });

const origin = (process.env.SECPAR_ORIGIN ?? "").trim().replace(/\/+$/, "");
let url;
try { url = new URL(origin); } catch { url = null; }
if (!url || !["https:", "http:"].includes(url.protocol) || url.pathname !== "/" || url.search || url.username) {
  console.error("Set SECPAR_ORIGIN to the address the apps use, such as https://secpar.example.com or http://192.168.1.20:8787");
  process.exit(1);
}

// The key that signs friends' access grants. Made once and kept.
const keyFile = join(data, "grant-key.json");
if (!existsSync(keyFile)) {
  const { privateKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  writeFileSync(keyFile, JSON.stringify({ ...privateKey.export({ format: "jwk" }), alg: "ES256", kid: `self-${Date.now().toString(36)}`, use: "sig" }));
  chmodSync(keyFile, 0o600);
}

function vars(file, values) {
  // Single quotes keep the value as it is (the signing key is JSON). Values never hold one.
  const lines = Object.entries(values).filter(([, v]) => v && !String(v).includes("'") && !String(v).includes("\n")).map(([k, v]) => `${k}='${v}'`);
  writeFileSync(file, lines.join("\n") + "\n", { mode: 0o600 });
}
vars("/srv/accounts/.dev.vars", {
  GRANT_PRIVATE_JWK: readFileSync(keyFile, "utf8"),
  RESEND_API_KEY: process.env.RESEND_API_KEY,
  EMAIL_FROM: process.env.EMAIL_FROM,
  // Without an email provider, sign-up and reset codes go to this container's log.
  MAIL_LOG: process.env.RESEND_API_KEY ? "" : "1",
  FEDERATION: process.env.FEDERATION,
  COMMUNITY_RELAYS: process.env.COMMUNITY_RELAYS,
  FEDERATION_BLOCK: process.env.FEDERATION_BLOCK,
});
vars("/srv/rendezvous/.dev.vars", {
  TURN_SECRET: process.env.TURN_SECRET,
  TURN_URLS: process.env.TURN_URLS,
  TURN_KEY_ID: process.env.TURN_KEY_ID,
  TURN_KEY_TOKEN: process.env.TURN_KEY_TOKEN,
});

// Configs for wrangler dev: the services see requests at the public address.
const scheme = url.protocol.slice(0, -1);
writeFileSync("/srv/rendezvous/wrangler.selfhost.jsonc", JSON.stringify({
  name: "secpar-rendezvous", main: "src/index.ts", compatibility_date: "2026-10-01",
  durable_objects: { bindings: [{ name: "ROOM", class_name: "Room" }] },
  migrations: [{ tag: "v1", new_sqlite_classes: ["Room"] }],
  dev: { ip: "127.0.0.1", port: 8788, local_protocol: "http", upstream_protocol: scheme, host: url.host },
}));
writeFileSync("/srv/accounts/wrangler.selfhost.jsonc", JSON.stringify({
  name: "secpar-accounts", main: "src/index.ts", compatibility_flags: ["nodejs_compat"], compatibility_date: "2026-11-04",
  vars: { PUBLIC_ORIGIN: url.origin, EMAIL_FROM: process.env.EMAIL_FROM ?? "" },
  d1_databases: [{ binding: "DB", database_name: "secpar-accounts", database_id: "00000000-0000-0000-0000-000000000000", migrations_dir: "migrations" }],
  durable_objects: { bindings: [{ name: "EVENTS", class_name: "Events" }] },
  migrations: [{ tag: "events-v1", new_sqlite_classes: ["Events"] }],
  services: [{ binding: "RELAY", service: "secpar-rendezvous", entrypoint: "Turn" }],
  dev: { ip: "127.0.0.1", port: 8789, local_protocol: "http", upstream_protocol: scheme, host: url.host },
}));

const wrangler = (dir, args, opts = {}) => [join(dir, "node_modules/.bin/wrangler"), args, { cwd: dir, stdio: "inherit", ...opts }];

// Every database migration, in order. Safe to run on every start.
const migrate = spawnSync(...wrangler("/srv/accounts", ["d1", "migrations", "apply", "DB", "--local", "--persist-to", state, "-c", "wrangler.selfhost.jsonc"], { env: { ...process.env, CI: "1" } }));
if (migrate.status !== 0) { console.error("Database migrations failed"); process.exit(1); }

const children = [];
function run(dir, extra) {
  const [cmd, args, opts] = wrangler(dir, ["dev", "-c", "wrangler.selfhost.jsonc", "--persist-to", state, "--show-interactive-dev-session=false", ...extra]);
  const child = spawn(cmd, args, opts);
  child.on("exit", (code) => { console.error(`${dir} stopped (${code}); stopping`); process.exit(1); });
  children.push(child);
}
// Each dev process also opens a debugger port; give them their own, on loopback.
run("/srv/rendezvous", ["--inspector-port", "9231"]);
run("/srv/accounts", ["--inspector-port", "9232", "--test-scheduled"]);
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => { children.forEach((c) => c.kill(signal)); process.exit(0); });

// The relay answers its four paths; everything else is the account service.
const RELAY = new Set(["/v1/host", "/v1/phone", "/v1/guest", "/v1/turn"]);
const target = (path) => (RELAY.has(path.split("?")[0]) ? 8788 : 8789);
// Who is asking, as the services expect it from Cloudflare: Caddy's X-Forwarded-For when the
// request came through Caddy on this machine's network, else the connection's own address.
const local = (ip) => /^(::ffff:)?(127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)|^::1$/.test(ip ?? "");
function stamp(req) {
  const peer = req.socket.remoteAddress ?? "";
  const forwarded = String(req.headers["x-forwarded-for"] ?? "").split(",")[0].trim();
  req.headers["cf-connecting-ip"] = (local(peer) && forwarded ? forwarded : peer).replace(/^::ffff:/, "");
}
const server = http.createServer((req, res) => {
  if ((req.url ?? "").startsWith("/__scheduled")) { res.writeHead(404).end(); return; }
  stamp(req);
  const up = http.request({ host: "127.0.0.1", port: target(req.url ?? "/"), method: req.method, path: req.url, headers: req.headers }, (r) => {
    res.writeHead(r.statusCode ?? 502, r.headers);
    r.pipe(res);
  });
  up.on("error", () => { if (!res.headersSent) res.writeHead(502); res.end(); });
  req.pipe(up);
});
// WebSockets (apps' live updates, hosts and devices on the relay) pass straight through.
server.on("upgrade", (req, socket, head) => {
  stamp(req);
  const up = net.connect(target(req.url ?? "/"), "127.0.0.1", () => {
    up.write(`${req.method} ${req.url} HTTP/1.1\r\n` + Object.entries(req.headers).map(([k, v]) => `${k}: ${v}`).join("\r\n") + "\r\n\r\n");
    up.write(head);
    up.pipe(socket);
    socket.pipe(up);
  });
  up.on("error", () => socket.destroy());
  socket.on("error", () => up.destroy());
});
server.listen(8787, "0.0.0.0", () => console.log(`Secpar server for ${url.origin} on port 8787`));

// The account service's hourly clean-up.
setInterval(() => {
  http.get({ host: "127.0.0.1", port: 8789, path: "/__scheduled?cron=0+*+*+*+*" }, (r) => r.resume()).on("error", () => {});
}, 3600_000).unref();
