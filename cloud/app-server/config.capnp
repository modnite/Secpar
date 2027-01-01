# The account server inside the app. The app fills in the address, the data folder and the
# values that fromEnvironment names, and starts: workerd serve config.capnp
using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "front", worker = (modules = [(name = "front.js", esModule = embed "front.js")], compatibilityDate = "2026-11-04",
      bindings = [(name = "ACCOUNTS", service = "accounts"), (name = "KEY", fromEnvironment = "SECPAR_KEY"), (name = "PUBLIC_ORIGIN", fromEnvironment = "PUBLIC_ORIGIN")])),
    (name = "accounts", worker = (modules = [(name = "accounts.js", esModule = embed "accounts.js")], compatibilityDate = "2026-11-04",
      bindings = [
        (name = "MIGRATIONS", text = embed "migrations.json"),
        (name = "DATABASE", durableObjectNamespace = "Database"), (name = "EVENTS", durableObjectNamespace = "Events"),
        (name = "PUBLIC_ORIGIN", fromEnvironment = "PUBLIC_ORIGIN"), (name = "GRANT_PRIVATE_JWK", fromEnvironment = "GRANT_PRIVATE_JWK"),
        (name = "MAIL_LOG", text = "1"), (name = "NO_EMAIL", text = "1"), (name = "FEDERATION", text = "off"), (name = "COMMUNITY_RELAYS", text = "off")],
      durableObjectNamespaces = [(className = "Database", uniqueKey = "secpar-accounts", enableSql = true), (className = "Events", uniqueKey = "secpar-events", enableSql = true)],
      durableObjectStorage = (localDisk = "data"))),
    (name = "data", disk = (path = "data", writable = true)),
  ],
  sockets = [(name = "http", address = "127.0.0.1:0", http = (), service = "front")],
);
