import { $, node, toast } from "../core/dom.js";
import { log } from "../core/state.js";
let gateway,
  catalog = { plugins: [], root: "" },
  bundled = { packs: [] };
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
  $("plugin-git-form").onsubmit = async (event) => {
    event.preventDefault();
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    const url = $("plugin-git-url").value.trim();
    const ref = $("plugin-git-ref").value.trim();
    const submit = event.submitter || $("plugin-git-form").querySelector('button[type="submit"]');
    if (submit) submit.disabled = true;
    try {
      const row = await gateway.request("plugins.install_git", {
        url,
        ...(ref ? { ref } : {}),
      });
      log(`Installed Git skill pack ${row.name} v${row.version}`);
      toast(`Installed ${row.name}`);
      $("plugin-git-url").value = "";
      $("plugin-git-ref").value = "";
      await loadPlugins();
    } catch (error) {
      toast(error.message, true);
    } finally {
      if (submit) submit.disabled = false;
    }
  };
}
export async function loadPlugins() {
  const [listed, packs] = await Promise.all([
    gateway.request("plugins.list", {}),
    gateway.request("plugins.catalog", {}),
  ]);
  catalog = listed;
  bundled = packs || { packs: [] };
  $("plugin-root-label").textContent = catalog.root || "LOCAL PACK";
  render();
}
async function mutate(method, params, message, button = null) {
  if (button) button.disabled = true;
  try {
    await gateway.request(method, params);
    log(message);
    toast(message);
    await loadPlugins();
    return true;
  } catch (error) {
    toast(error.message, true);
    return false;
  } finally {
    if (button) button.disabled = false;
  }
}
function renderCatalog() {
  const packs = bundled.packs || [];
  const count = $("plugin-catalog-count");
  if (count)
    count.textContent = `${packs.length} PACK${packs.length === 1 ? "" : "S"}`;
  const cards = packs.map((pack) => {
    const installed = Boolean(pack.installed);
    const tag = !installed
      ? { text: "ONE-CLICK INSTALL", cls: "accent" }
      : pack.enabled
        ? { text: "INSTALLED · ENABLED", cls: "positive" }
        : { text: "INSTALLED · DISABLED", cls: "neutral" };
    const names = (pack.skills || []).map((skill) => skill.name);
    const preview =
      names.slice(0, 6).join(", ") +
      (names.length > 6 ? `, +${names.length - 6} more` : "");
    const action = installed
      ? pack.enabled
        ? node(
            "button",
            { class: "button secondary small", type: "button", disabled: "disabled" },
            "Installed",
          )
        : node(
            "button",
            {
              class: "button small",
              type: "button",
              onclick: (event) =>
                mutate(
                  "plugins.set_enabled",
                  { name: pack.name, enabled: true },
                  `Enabled plugin ${pack.name}`,
                  event.currentTarget,
                ),
            },
            "Enable",
          )
      : node(
          "button",
          {
            class: "button small",
            type: "button",
            onclick: (event) =>
              mutate(
                "plugins.install_pack",
                { name: pack.name },
                `Installed ${pack.name} (${pack.skill_count} skills)`,
                event.currentTarget,
              ),
          },
          "Install",
        );
    return node(
      "article",
      { class: "catalog-card", "data-pack": pack.name },
      node(
        "div",
        { class: "catalog-head" },
        node("strong", {}, `${pack.name} · v${pack.version}`),
        node("span", { class: "tag " + tag.cls }, tag.text),
      ),
      node("p", { class: "field-note" }, pack.description || "No description."),
      node(
        "p",
        { class: "field-note" },
        `${pack.skill_count} skill${pack.skill_count === 1 ? "" : "s"}${preview ? `: ${preview}` : ""}`,
      ),
      node("div", { class: "form-actions" }, action),
    );
  });
  if (!cards.length)
    cards.push(
      node(
        "p",
        { class: "empty-note" },
        "No bundled packs in this build. Use Advanced install for a local folder or public Git pack.",
      ),
    );
  $("plugin-catalog").replaceChildren(...cards);
}
function render() {
  renderCatalog();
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
      row.source_url
        ? node(
            "p",
            { class: "field-note" },
            `Git ${row.source_url}${row.source_ref ? ` @ ${row.source_ref}` : " @ default branch"} · ${row.source_commit ? row.source_commit.slice(0, 12) : "revision unknown"}`,
          )
        : null,
      node(
        "p",
        { class: "field-note" },
        `v${row.version || "?"} · ${row.skills.length} skill(s)` +
          (row.skills.length
            ? `: ${row.skills
                .map(
                  (skill) =>
                    `${skill.name} (priority ${skill.priority ?? 0}${skill.depends_on?.length ? `; needs ${skill.depends_on.join(", ")}` : ""})`,
                )
                .join(", ")}`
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
        row.source_url
          ? node(
              "button",
              {
                class: "button secondary",
                type: "button",
                onclick: (event) =>
                  mutate(
                    "plugins.update_git",
                    { name: row.name },
                    `Updated Git skill pack ${row.name}`,
                    event.currentTarget,
                  ),
              },
              "Update from Git",
            )
          : null,
      ),
    ),
  );
  if (!cards.length)
    cards.push(
      node(
        "p",
        { class: "empty-note" },
        "No plugins installed yet. Install a pack from the catalog on the right with one click.",
      ),
    );
  $("plugin-cards").replaceChildren(...cards);
}
