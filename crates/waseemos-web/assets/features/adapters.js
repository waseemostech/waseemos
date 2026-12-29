import { $, node, toast } from "../core/dom.js";

let gateway;
let rows = [];
let lastUpdated = null;

const count = (id, value) => {
  $(id).textContent = String(value);
};

function statusOf(row) {
  if (row.platform_supported === false) return ["Unsupported platform", "unavailable"];
  if (!row.implemented) return ["Not implemented", "unavailable"];
  if (row.connected === true) return ["Connected", "connected"];
  if (row.source === "agent_tool")
    return row.enabled ? ["Available · host tool", "ready"] : ["Unavailable", "setup"];
  if (row.source === "gateway_transport") return ["Available · gateway", "ready"];
  if (row.enabled === false) return ["Disabled", "setup"];
  if (row.configured === false) return ["Needs configuration", "setup"];
  if (row.enabled === true && row.configured === true)
    return ["Ready · stopped", "ready"];
  return ["Disconnected", "setup"];
}

function reasonLabel(reason) {
  const labels = {
    ready: "Connection is active",
    connected: "Connection is active",
    not_started: "Configured and enabled; service is not started",
    disabled: "Implemented but disabled in gateway configuration",
    not_configured: "Required settings are missing",
    missing_credentials: "Required credentials are missing",
    disconnected: "Configured but not connected",
    not_implemented: "No runtime implementation is registered",
    unsupported_platform: "Not supported by this build platform",
    no_tool: "Required agent tools are unavailable",
    capability_only: "Host capability is present; no separate connection state exists",
  };
  return labels[reason] || String(reason || "Status unavailable").replaceAll("_", " ");
}

function render() {
  const filter = $("adapter-filter").value.trim().toLocaleLowerCase();
  const visible = rows.filter((row) =>
    [row.title, row.id, row.purpose, row.source, row.reason, statusOf(row)[0]]
      .filter(Boolean)
      .join(" ")
      .toLocaleLowerCase()
      .includes(filter),
  );
  count("adapter-count-total", rows.length);
  count("adapter-count-implemented", rows.filter((row) => row.implemented).length);
  count("adapter-count-configured", rows.filter((row) => row.configured === true).length);
  count("adapter-count-connected", rows.filter((row) => row.connected === true).length);
  $("adapter-updated").textContent = lastUpdated
    ? `Updated ${lastUpdated.toLocaleTimeString()}`
    : "Status not loaded";

  const cards = visible.map((row) => {
    const [label, kind] = statusOf(row);
    const facts = [
      ["Implemented", row.implemented],
      ["Configured", row.configured],
      ["Enabled", row.enabled],
      ["Connected", row.connected],
      ["Available", row.available],
    ].filter(([, value]) => value !== null && value !== undefined);
    return node(
      "article",
      { class: "adapter-card" },
      node(
        "div",
        { class: "adapter-card-head" },
        node(
          "div",
          { class: "adapter-identity" },
          node("span", { class: "adapter-mark", "aria-hidden": "true" }, row.title.slice(0, 1).toUpperCase()),
          node("div", {}, node("h2", {}, row.title), node("code", {}, row.id)),
        ),
        node("span", { class: `adapter-state ${kind}` }, label),
      ),
      node("p", { class: "adapter-purpose" }, row.purpose),
      node(
        "div",
        { class: "adapter-facts" },
        ...facts.map(([name, value]) =>
          node(
            "span",
            { class: `adapter-fact ${value ? "positive" : "neutral"}` },
            node("span", { "aria-hidden": "true" }, value ? "●" : "○"),
            `${name} · ${value ? "Yes" : "No"}`,
          ),
        ),
      ),
      node(
        "div",
        { class: "adapter-card-footer" },
        node("span", { class: "adapter-source" }, `Source · ${row.source.replaceAll("_", " ")}`),
        node("span", { class: "adapter-reason" }, reasonLabel(row.reason)),
      ),
    );
  });
  if (!cards.length)
    cards.push(
      node("p", { class: "empty-note adapter-empty" }, filter ? "No adapter matches this filter." : "The gateway returned an empty adapter catalog."),
    );
  $("adapter-cards").replaceChildren(...cards);
}

export function initAdapters(client) {
  gateway = client;
  $("adapters-refresh").onclick = () => loadAdapters().catch((error) => toast(error.message, true));
  $("adapter-filter").addEventListener("input", render);
}

export async function loadAdapters() {
  if (!gateway?.ready) return;
  const catalog = await gateway.request("adapters.slots.list", {});
  if (!Array.isArray(catalog.slots)) throw new Error("Gateway returned an invalid adapter catalog");
  rows = catalog.slots;
  lastUpdated = new Date();
  render();
}
