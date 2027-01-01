/** The part of D1 that the services use, over one SQLite file in the app's own folder. */
import { DurableObject } from "cloudflare:workers";

type Row = Record<string, unknown>;
type Value = string | number | null | ArrayBuffer;
type Job = { sql: string; values: Value[] };
type Done = { results: Row[]; changes: number; last: number };

/** Holds the database. Every call is one transaction. */
export class Database extends DurableObject<{ MIGRATIONS: string }> {
  constructor(ctx: DurableObjectState, env: { MIGRATIONS: string }) {
    super(ctx, env);
    const sql = ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS d1_migrations(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL)");
    const have = new Set(sql.exec("SELECT name FROM d1_migrations").toArray().map((r) => r.name));
    for (const [name, text] of JSON.parse(env.MIGRATIONS) as [string, string][]) {
      if (have.has(name)) continue;
      // All of one migration or nothing: a failure leaves the database as it was, and the server does not start.
      ctx.storage.transactionSync(() => {
        sql.exec("PRAGMA defer_foreign_keys=ON");
        sql.exec(text);
        sql.exec("INSERT INTO d1_migrations(name) VALUES(?)", name);
      });
    }
  }
  run(jobs: Job[]): Done[] {
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => jobs.map(({ sql: text, values }) => {
      const results = sql.exec(text, ...values).toArray() as Row[];
      const { c, l } = sql.exec("SELECT changes() AS c, last_insert_rowid() AS l").one() as { c: number; l: number };
      return { results, changes: /^\s*(insert|update|delete|replace|with)/i.test(text) ? c : 0, last: l };
    }));
  }
}

type Store = { run(jobs: Job[]): Promise<Done[]> };
const value = (v: unknown): Value => {
  if (v === undefined) throw new Error("D1_TYPE_ERROR: undefined");
  if (typeof v === "boolean") return v ? 1 : 0;
  return v instanceof Uint8Array ? (v.slice().buffer as ArrayBuffer) : (v as Value);
};
const wrap = (d: Done) => ({ success: true as const, results: d.results, meta: { changes: d.changes, last_row_id: d.last } });

class Statement {
  constructor(private store: () => Store, readonly sql: string, readonly values: Value[] = []) {}
  bind(...values: unknown[]) { return new Statement(this.store, this.sql, values.map(value)); }
  async all() { return wrap((await this.store().run([{ sql: this.sql, values: this.values }]).catch(failed))[0]); }
  run() { return this.all(); }
  async first(column?: string) {
    const row = (await this.all()).results[0];
    return row === undefined ? null : column ? row[column] : row;
  }
}
/** Errors read as D1's do: the services look for "UNIQUE constraint failed" in them. */
function failed(e: unknown): never { throw new Error(`D1_ERROR: ${e instanceof Error ? e.message : e}`); }

export function database(ns: DurableObjectNamespace): D1Database {
  const store = () => ns.get(ns.idFromName("accounts")) as unknown as Store;
  return {
    prepare: (sql: string) => new Statement(store, sql),
    batch: async (list: Statement[]) => (await store().run(list.map(({ sql, values }) => ({ sql, values }))).catch(failed)).map(wrap),
  } as unknown as D1Database;
}
