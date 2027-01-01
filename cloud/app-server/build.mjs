// Bundles the services for the account server inside the app: node build.mjs <out folder>
import { build } from "esbuild";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
const here = import.meta.dirname, out = process.argv[2];
mkdirSync(out, { recursive: true });
for (const [name, entry] of [["front", "front.ts"], ["accounts", "accounts.ts"], ["rendezvous", "../rendezvous/src/index.ts"]])
  await build({ entryPoints: [join(here, entry)], outfile: join(out, name + ".js"), bundle: true, minify: true, format: "esm", target: "es2024", platform: "neutral", external: ["cloudflare:*", "node:*"], logLevel: "warning" });
const dir = join(here, "../accounts/migrations");
writeFileSync(join(out, "migrations.json"), JSON.stringify(readdirSync(dir).filter((f) => f.endsWith(".sql")).sort().map((f) => [f, readFileSync(join(dir, f), "utf8")])));
