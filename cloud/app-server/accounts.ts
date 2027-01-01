/** The account service as it is, with the app's own database. */
import service, { type Env } from "../accounts/src/index";
import { database } from "./db";
export { Events } from "../accounts/src/events";
export { Database } from "./db";

type Own = Env & { DATABASE: DurableObjectNamespace; RELAY_SERVICE?: unknown };
const own = (env: Own): Env => ({ ...env, DB: database(env.DATABASE) });
export default {
  fetch: (request: Request, env: Own, ctx: ExecutionContext) => service.fetch(request, own(env), ctx),
  scheduled: (event: ScheduledController, env: Own, ctx: ExecutionContext) => service.scheduled(event, own(env), ctx),
};
