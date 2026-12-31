import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const assets = join(root, "crates/waseemos-web/assets");
const html = await readFile(join(assets, "index.html"), "utf8");

async function javascriptFiles(directory) {
  const rows = await readdir(directory, { withFileTypes: true });
  const files = await Promise.all(
    rows.map((row) => {
      const path = join(directory, row.name);
      return row.isDirectory()
        ? javascriptFiles(path)
        : row.isFile() && row.name.endsWith(".js")
          ? [path]
          : [];
    }),
  );
  return files.flat();
}

const jsPaths = await javascriptFiles(assets);
const js = (
  await Promise.all(jsPaths.map((path) => readFile(path, "utf8")))
).join("\n");

function attributes(tag) {
  const values = new Map();
  const pattern = /([^\s=/>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g;
  for (const match of tag.matchAll(pattern)) {
    if (match[1] !== "button" && match[1] !== "form")
      values.set(match[1], match[2] ?? match[3] ?? match[4] ?? "");
  }
  return values;
}

function staticControls(source) {
  const forms = [];
  const buttons = [];
  const tokens = /<\/?(?:form|button)\b[^>]*>/gi;
  for (const match of source.matchAll(tokens)) {
    const token = match[0];
    if (/^<\//.test(token)) {
      if (/^<\/form\b/i.test(token)) forms.pop();
      continue;
    }
    if (/^<form\b/i.test(token)) {
      const id = attributes(token).get("id") || "";
      forms.push(id);
      if (id) formsById.set(id, true);
    } else {
      buttons.push({ attrs: attributes(token), form: forms.at(-1) || "" });
    }
  }
  return { forms: [...formsById.keys()], buttons };
}

const formsById = new Map();
const controls = staticControls(html);

function escaped(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function formHasSubmitHandler(id) {
  const key = escaped(id);
  return new RegExp(
    `(?:\\$\\(["']${key}["']\\)|getElementById\\(["']${key}["']\\))\\.(?:onsubmit|addEventListener\\(["']submit)`,
  ).test(js);
}

function buttonHasHandler(id) {
  const key = escaped(id);
  const direct = new RegExp(
    `(?:\\$\\(["']${key}["']\\)|getElementById\\(["']${key}["']\\))\\.(?:onclick|addEventListener\\(["']click)`,
  ).test(js);
  if (direct) return true;

  const variable = js.match(
    new RegExp(
      `(?:const|let|var)\\s+(\\w+)\\s*=\\s*document\\.getElementById\\(["']${key}["']\\)`,
    ),
  )?.[1];
  return Boolean(variable && new RegExp(`\\b${variable}\\.onclick\\s*=`).test(js));
}

test("every static Web UI button routes to a click or form handler", () => {
  const failures = [];
  for (const { attrs, form } of controls.buttons) {
    if (attrs.has("data-view")) {
      if (!js.includes('#navigation [data-view]'))
        failures.push(`navigation button ${attrs.get("data-view")} has no delegated handler`);
      continue;
    }
    if (attrs.has("data-go")) {
      if (!js.includes('querySelectorAll("[data-go]")'))
        failures.push(`shortcut button ${attrs.get("data-go")} has no delegated handler`);
      continue;
    }

    if (form && (attrs.get("type") || "submit") === "submit") {
      if (!formHasSubmitHandler(form))
        failures.push(`submit button in form ${form} has no submit handler`);
      continue;
    }

    const id = attrs.get("id");
    if (!id || !buttonHasHandler(id))
      failures.push(`button ${id || "<unnamed>"} has no click handler`);
  }
  assert.equal(failures.length, 0, failures.join("\n"));
  assert.ok(controls.buttons.length >= 40, "static button scan did not see the UI controls");
  assert.ok(controls.forms.length >= 7, "static form scan did not see the UI forms");
});

test("Web UI page routes match rendered pages and navigation targets", () => {
  const pages = new Set([...html.matchAll(/\bdata-page="([^"]+)"/g)].map((m) => m[1]));
  const nav = new Set([...html.matchAll(/\bdata-view="([^"]+)"/g)].map((m) => m[1]));
  const shortcuts = [...html.matchAll(/\bdata-go="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual([...nav].sort(), [...pages].sort());
  for (const target of shortcuts) assert.ok(pages.has(target), `missing shortcut page ${target}`);
});

test("custom provider identifier pattern compiles in modern browser v mode", () => {
  const pattern = html.match(/id="provider-name"[\s\S]*?pattern="([^"]+)"/)?.[1];
  assert.ok(pattern, "provider identifier input must keep native validation");
  const validator = new RegExp(`^(?:${pattern})$`, "v");
  assert.equal(validator.test("ui-probe_42"), true);
  assert.equal(validator.test("bad provider"), false);
});

test("Web UI, CLI and TUI RPC literals exist in the gateway protocol", async () => {
  const protocol = await readFile(
    join(root, "crates/waseemos-gateway/src/protocol.rs"),
    "utf8",
  );
  const mapping = protocol.split("pub const fn as_str(self) ->", 2)[1].split(
    "/// Parse a wire method name",
    1,
  )[0];
  const gatewayMethods = new Set(
    [...mapping.matchAll(/=>\s*"([a-z][a-z0-9_.-]+)"/g)].map((m) => m[1]),
  );
  const cli = await readFile(join(root, "crates/waseemos-cli/src/main.rs"), "utf8");
  const tui = await Promise.all(
    ["actions.rs", "lib.rs"].map((name) =>
      readFile(join(root, "crates/waseemos-tui/src", name), "utf8"),
    ),
  ).then((files) => files.join("\n"));
  const sources = `${js}\n${cli}\n${tui}`;
  const methods = new Set([
    ...[...sources.matchAll(/(?:gateway|this|client|abort_client)\.request\(\s*["']([a-z][a-z0-9_.-]+)["']/g)].map((m) => m[1]),
    ...[...sources.matchAll(/\bmutate\(\s*["']([a-z][a-z0-9_.-]+)["']/g)].map((m) => m[1]),
    ...[...cli.matchAll(/"(channels\.(?:login|status|start|stop|logout)|pairing\.(?:approve|list))"/g)].map((m) => m[1]),
  ]);
  const unknown = [...methods].filter((method) => !gatewayMethods.has(method));
  assert.equal(unknown.length, 0, `unimplemented gateway RPCs: ${unknown.join(", ")}`);
  assert.ok(methods.size >= 30, `expected a meaningful traced RPC surface, found ${methods.size}`);
});

function elementById(id) {
  const start = html.indexOf(`id="${id}"`);
  assert.ok(start >= 0, `missing element #${id}`);
  return html.slice(start);
}

test("one-key provider flow asks only for an API key; manual fields stay in Advanced", () => {
  const quickStart = html.indexOf('id="quick-form"');
  const quickEnd = html.indexOf("</form>", quickStart);
  assert.ok(quickStart >= 0 && quickEnd > quickStart, "quick-connect form is missing");
  const quickForm = html.slice(quickStart, quickEnd);
  assert.match(quickForm, /id="quick-api-key"/, "quick form needs the API key input");
  assert.match(quickForm, /id="quick-provider"/, "quick form needs the provider selector");
  assert.match(quickForm, /id="quick-connect-button"[^>]*type="submit"|type="submit"[^>]*id="quick-connect-button"/);
  for (const manual of ["provider-url", "provider-model", "provider-env", "provider-format", "provider-auth"]) {
    assert.ok(
      !quickForm.includes(`id="${manual}"`),
      `manual field #${manual} must not be required in the quick-connect form`,
    );
  }
  assert.match(html, /<option value="auto">Auto-detect from key/, "provider selector must default to auto-detect");
  const advancedStart = html.indexOf('<details class="panel advanced-panel" id="advanced-settings"');
  assert.ok(advancedStart >= 0, "advanced settings must be a collapsed <details> panel");
  const advanced = html.slice(advancedStart, html.indexOf("</details>", advancedStart));
  for (const legacy of [
    "provider-form",
    "provider-name",
    "provider-model",
    "provider-url",
    "provider-format",
    "provider-env",
    "provider-key",
    "provider-auth",
    "test-provider",
    "key-state",
  ]) {
    assert.ok(advanced.includes(`id="${legacy}"`), `advanced settings lost #${legacy}`);
  }
  assert.match(advanced, /<form id="provider-form">/, "advanced editor keeps the provider form");
  assert.ok(
    html.includes('id="model-panel"') &&
      html.includes('id="model-list"') &&
      html.includes('id="model-search"') &&
      html.includes('id="models-refresh"') &&
      html.includes('id="model-active"'),
    "live model panel controls are incomplete",
  );
  assert.ok(html.includes('id="provider-summary-strip"'), "summary strip is missing");
  assert.ok(
    html.indexOf('id="advanced-settings"') > html.indexOf('id="quick-connect"'),
    "Advanced settings must come after Quick connect",
  );
});

test("providers script wires autoconfigure, live models and model switching", () => {
  const providers = js.slice(js.indexOf("initProviders"));
  assert.ok(js.includes('gateway.request("providers.autoconfigure"'), "quick connect must call providers.autoconfigure");
  assert.ok(js.includes('gateway.request("providers.models"'), "live model panel must call providers.models");
  assert.match(js, /\$\("quick-form"\)\.onsubmit\s*=/, "quick form submit handler is missing");
  assert.match(js, /\$\("models-refresh"\)\.onclick\s*=/, "model refresh handler is missing");
  assert.match(js, /\$\("model-search"\)\.oninput\s*=/, "model filter handler is missing");
  assert.match(js, /\$\("new-provider"\)\.onclick\s*=/, "custom endpoint handler is missing");
  assert.match(js, /\$\("provider-form"\)\.onsubmit\s*=/, "advanced provider form handler is missing");
  assert.ok(providers.length > 0, "initProviders export not found");
  const switchBody = js.slice(js.indexOf("async function switchModel"));
  assert.match(switchBody, /gateway\.request\("providers\.configure"/, "model switching must persist through providers.configure");
  assert.match(switchBody, /model:\s*qualified/, "model switching must send the selected provider/model");
  for (const status of ["positive", "warn", "neutral", "accent"])
    assert.ok(js.includes(`"${status}"`), `status pill class ${status} is unused`);
  assert.match(elementById("quick-connect"), /Paste your API key/);
  assert.match(elementById("quick-connect"), /quick-hints/, "quick connect should show the automatic steps");
  const advancedBlock = html.slice(html.indexOf('id="advanced-settings"'), html.indexOf("</details>", html.indexOf('id="advanced-settings"')));
  assert.ok(advancedBlock.includes('id="codex-panel"'), "Codex account card belongs in Advanced settings");
});

test("one-key provider styles and readable form controls are defined", async () => {
  const design = await readFile(join(assets, "styles/design.css"), "utf8");
  for (const selector of [
    ".summary-strip",
    ".summary-chip",
    ".quick-grid",
    ".quick-connect",
    ".quick-form",
    ".quick-steps",
    ".quick-result.success",
    ".quick-result.error",
    ".model-panel",
    ".model-active-card",
    ".model-toolbar",
    ".model-row",
    ".advanced-panel > summary",
    ".advanced-layout",
    ".provider-card-text",
    ".form-field",
    ".field-label",
    ".field-help",
    ".tag.positive",
    ".tag.warn",
    ".tag.accent",
    ".tag.neutral",
  ]) {
    assert.ok(design.includes(selector), `design.css is missing ${selector}`);
  }
  assert.match(design, /input,\s*select,\s*textarea\s*\{[^}]*font-size:\s*14px/s, "form controls must render at 14px");
  assert.match(design, /\.field-help\s*\{[^}]*color:\s*var\(--muted\)/s, "help text must use the muted contrast token");
  assert.match(design, /@media \(max-width: 1100px\)[\s\S]*\.quick-grid\s*\{[^}]*grid-template-columns: minmax\(0, 1fr\)/, "quick grid must collapse below 1100px");
  assert.match(design, /@media \(max-width: 760px\)[\s\S]*\.model-row\s*\{[^}]*grid-template-columns: minmax\(0, 1fr\) auto/, "model rows must reflow on mobile");
  const base = await readFile(join(assets, "styles/base.css"), "utf8");
  assert.ok(base.includes("--muted:") && base.includes("--faint:"), "contrast tokens are missing");
});

test("every tab opens from a hash deep link and fits a laptop viewport without page scroll", async () => {
  const app = await readFile(join(assets, "app.js"), "utf8");
  const views = await readdir(join(assets, "features"));
  assert.ok(views.includes("quota.js"), "quota feature must exist");
  const deepLink = app.match(/if \(\s*\[([^\]]+)\]\.includes\(requested\)/s);
  assert.ok(deepLink, "app.js must map hash deep links to views");
  for (const view of [
    "overview",
    "chat",
    "providers",
    "quota",
    "plugins",
    "adapters",
    "automation",
    "files",
    "activity",
    "settings",
  ]) {
    assert.ok(deepLink[1].includes(`"${view}"`), `hash deep link is missing the ${view} view`);
  }
  const design = await readFile(join(assets, "styles/design.css"), "utf8");
  assert.match(
    design,
    /\.session-history\s*\{[^}]*min-height:\s*0/s,
    "sidebar chat history must shrink instead of clipping the runtime status block",
  );
  assert.match(
    design,
    /\[data-page="overview"\] \.provider-list\s*\{[^}]*max-height:[^}]*overflow-y:\s*auto/s,
    "overview provider list must scroll inside its own panel",
  );
  assert.match(
    design,
    /\[data-page="adapters"\] \.adapter-grid\s*\{[^}]*max-height:\s*calc\(100dvh[^}]*overflow-y:\s*auto/s,
    "adapter catalog must scroll inside its own panel",
  );
  assert.match(
    design,
    /\[data-page="settings"\] \.config-view\s*\{[^}]*max-height:\s*\d+px/s,
    "raw configuration view must be height-bounded",
  );
  assert.match(
    design,
    /\.quick-hints li::before\s*\{[^}]*content:\s*"\\2713"/s,
    "quick-connect hint checkmark must be the real check glyph",
  );
  assert.ok(!design.includes("\u00b9" + "3"), "mojibake glyph must not remain in the stylesheet");
});

test("provider model panel, summary chips and quick connect report state truthfully", async () => {
  const providers = await readFile(join(assets, "features/providers.js"), "utf8");
  assert.match(
    providers,
    /count\.textContent = "NO MATCH";/,
    "an empty model filter must not keep claiming live models are listed",
  );
  assert.match(
    providers,
    /count\.textContent = `\$\{shown\.length\} OF \$\{filtered\.length\} MODELS`;/,
    "a filtered model list must show how many rows of how many matches are rendered",
  );
  assert.match(
    providers,
    /LIVE MODEL\$\{filtered\.length === 1 \? "" : "S"\}/,
    "a single live model must use the singular label",
  );
  assert.match(
    providers,
    /node\("strong", \{ id: "summary-switch" \}, switchSummaryText\(\)\)/,
    "the auto-switch summary chip must reflect the real model-list state",
  );
  for (const text of [
    "On · checking live list…",
    "On · live list unavailable",
    "On · no live list yet",
  ]) {
    assert.ok(providers.includes(text), `summary chip is missing the state text: ${text}`);
  }
  assert.match(
    providers,
    /`\$\{ready\} of \$\{catalog\.providers\.length\}`/,
    "ready providers must be shown against the total provider count",
  );
  assert.match(
    providers,
    /box\.textContent = error\.message;\s*\n\s*\$\("quick-hints"\)\.hidden = true;/,
    "a failed one-key connect must hide the green success hints",
  );
  assert.match(
    providers,
    /const resetQuickFeedback = \(\) => \{[\s\S]*?\$\("quick-hints"\)\.hidden = false;[\s\S]*?\};/,
    "editing the quick-connect form must reset the previous result",
  );
  assert.match(providers, /\$\("quick-api-key"\)\.oninput = resetQuickFeedback;/);
  assert.match(providers, /\$\("quick-provider"\)\.onchange = resetQuickFeedback;/);
  const design = await readFile(join(assets, "styles/design.css"), "utf8");
  assert.match(
    design,
    /@media \(max-height: 700px\)\s*\{[\s\S]*?\.nav-item\s*\{[^}]*padding:\s*5px 10px/s,
    "short laptop windows must compact the sidebar navigation",
  );
  assert.match(
    design,
    /#session-list\s*\{[^}]*min-height:\s*34px/s,
    "the sidebar chat list must always keep one full row visible",
  );
});

test("plugins catalog installs bundled packs in one click and keeps manual install advanced", async () => {
  const plugins = await readFile(join(assets, "features/plugins.js"), "utf8");
  assert.match(plugins, /gateway\.request\("plugins\.catalog"/, "catalog must load bundled packs");
  assert.match(plugins, /"plugins\.install_pack"/, "one-click install must call plugins.install_pack");
  assert.ok(html.includes('id="plugin-catalog"'), "Plugins page needs a catalog container");
  assert.ok(html.includes('id="plugin-catalog-panel"'), "Plugins page needs the catalog panel");
  const advanced = html.indexOf('id="plugin-advanced"');
  assert.ok(
    advanced > 0 && advanced < html.indexOf('id="plugin-form"'),
    "manual path/Git forms must live inside Advanced install",
  );
  assert.match(
    plugins,
    /Install a pack from the catalog on the right with one click/,
    "empty state must point at the one-click catalog",
  );
  const design = await readFile(join(assets, "styles/design.css"), "utf8");
  assert.match(design, /\[data-page="plugins"\] \.plugin-catalog\s*\{[^}]*overflow-y:\s*auto/s);
});

test("discovery RPCs get a longer idle deadline and key-shaped models are never shown", async () => {
  const rpc = await readFile(join(assets, "core/rpc.js"), "utf8");
  assert.match(rpc, /"providers\.autoconfigure":\s*60000/, "autoconfigure must allow slow live model lists");
  assert.match(rpc, /"providers\.models":\s*60000/, "providers.models must allow slow live model lists");
  assert.match(rpc, /methodIdleMs\(method, this\.agentIdleMs\)/, "request must use per-method idle deadlines");
  const providers = await readFile(join(assets, "features/providers.js"), "utf8");
  assert.match(providers, /export function looksLikeApiKey/, "providers.js must detect key-shaped values");
  assert.match(
    providers,
    /!looksLikeApiKey\(catalog\.model\.slice\(row\.name\.length \+ 1\)\)/,
    "key-shaped models must never prefill the model field",
  );
  assert.match(providers, /INVALID CONFIG/, "an active key-shaped model must be flagged instead of shown as ready");
});
