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
