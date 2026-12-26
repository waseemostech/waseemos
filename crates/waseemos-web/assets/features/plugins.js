import { $, node, toast } from "../core/dom.js";
import { log } from "../core/state.js";
let gateway,
  catalog = { plugins: [], root: "" };
export function initPlugins(client) {
  gateway = client;
  $("plugins-refresh").onclick = () =>
    loadPlugins().catch((error) => toast(error.message, true));
  $("plugin-form").onsubmit = async (event) => {
    event.preventDefault();
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    const path = $("plugin-path").value.trim();
    if (!path) return;
    const submit = event.submitter || $("plugin-form").querySelector('button[type="submit"]');
    if (submit) submit.disabled = true;
    try {
      const row = await gateway.request("plugins.install", { path });
      log(`Installed plugin ${row.name} v${row.version}`);
      toast(`Installed ${row.name}`);
      $("plugin-path").value = "";
      await loadPlugins();
    } catch (error) {
      toast(error.message, true);
    } finally {
      if (submit) submit.disabled = false;
    }
  };
}
export async function loadPlugins() {
  catalog = await gateway.request("plugins.list", {});
  $("plugin-root-label").textContent = catalog.root || "LOCAL PACK";
  render();
}
async function mutate(method, params, message, button = null) {
  if (button) button.disabled = true;
  try {
    await gateway.request(method, params);
    log(message);
    await loadPlugins();
  } catch (error) {
    toast(error.message, true);
  } finally {
    if (button) button.disabled = false;
  }
}
function render() {
  const cards = catalog.plugins.map((row) =>
    node(
      "article",
      { class: "plugin-card" },
      node(
        "div",
        { class: "plugin-head" },
        node("strong", {}, row.name),
        node(
          "span",
          { class: "tag" + (row.enabled && !row.error ? "" : " neutral") },
          row.error ? "ERROR" : row.enabled ? "ENABLED" : "DISABLED",
        ),
      ),
      node(
        "p",
        { class: "field-note" },
        row.error || row.description || "No description.",
      ),
      node(
        "p",
        { class: "field-note" },
        `v${row.version || "?"} · ${row.skills.length} skill(s)` +
          (row.skills.length
            ? `: ${row.skills.map((skill) => skill.name).join(", ")}`
            : ""),
      ),
      node(
        "div",
        { class: "form-actions" },
        node(
          "button",
          {
            class: "button secondary",
            type: "button",
            disabled: Boolean(row.error),
            onclick: () =>
              mutate(
                "plugins.set_enabled",
                { name: row.name, enabled: !row.enabled },
                `${row.enabled ? "Disabled" : "Enabled"} plugin ${row.name}`,
              ),
          },
          row.enabled ? "Disable" : "Enable",
        ),
        node(
          "button",
          {
            class: "button danger-button",
            type: "button",
            onclick: () => {
              if (
                !confirm(
                  `Remove plugin ${row.name}? Its copied pack directory is deleted.`,
                )
              )
                return;
              mutate(
                "plugins.remove",
                { name: row.name },
                `Removed plugin ${row.name}`,
              );
            },
          },
          "Remove",
        ),
      ),
    ),
  );
  if (!cards.length)
    cards.push(
      node(
        "p",
        { class: "field-note" },
        "No plugins installed yet. Install a pack from a local directory on the right.",
      ),
    );
  $("plugin-cards").replaceChildren(...cards);
}