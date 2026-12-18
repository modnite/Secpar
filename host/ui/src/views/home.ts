import { h, invoke, type State } from "../api";

function status(s: State): [string, string] {
  const n = s.devices.filter((d) => d.connected).length;
  if (s.locked && n) return ["warn", "Locked, device connected"];
  if (n === 1) return ["live", "Device connected"];
  if (n > 1) return ["live", `${n} devices connected`];
  return ["ok", "Ready"];
}

export function home(state: State): HTMLElement {
  const [tone, text] = status(state);
  const connected = state.devices.filter((d) => d.connected);
  const send = (id: string, folder: boolean) => invoke("send_file", { device: id, folder });
  return h(
    "section.view.home",
    {},
    h("div.hero", {},
      h(`span.pill.${tone}`, {}, h("i.dot"), text),
      h("h1.pc", {}, state.name)),
    connected.length
      ? h("ul.list.compact", {}, ...connected.map((d) => h("li.row", {}, h("i.dot.live"), h("span.grow.label", {}, d.name),
          h("button.ghost", { onclick: () => send(d.id, false) }, "Send a file"),
          h("button.ghost", { onclick: () => send(d.id, true) }, "Send folder"))))
      : null,
  );
}
