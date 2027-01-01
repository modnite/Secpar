// Account servers inside the app, found by name. Same rules as crates/secpar-home/src/lib.rs.

/** Connections to one server at a time, all together and from one address. An app holds a few. */
export const MAX_JOINED = 400;
export const MAX_JOINED_FROM_ONE = 60;
const CLAIMS_PER_DAY = 5;
const RESERVED = new Set(["secpar", "admin", "account", "accounts", "support", "help", "official", "relay", "www", "api", "localhost"]);

/** The room of the server with this name, or null when it can't be a name. */
export function homeRoom(name: string): string | null {
  return /^[a-z0-9](?:[a-z0-9-]{1,28})[a-z0-9]$/.test(name) && !name.includes("--") && !RESERVED.has(name) ? `home:${name}` : null;
}

/** When names were taken, with one more now, or null when that is too many for a day. */
export function claimed(at: number[], now: number): number[] | null {
  const today = at.filter((t) => t > now - 86400);
  return today.length >= CLAIMS_PER_DAY ? null : [...today, now];
}
