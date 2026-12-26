import { $, node, toast, identifier } from "../core/dom.js";
import { state, log } from "../core/state.js";
import { renderProviderSummary } from "./overview.js";
let gateway,
  catalog = { providers: [], model: "" },
  selected = "";
function fill(row) {
  selected = row.name;
  $("provider-name-label").textContent = row.name.toUpperCase();
  $("provider-name").value = row.name;
  $("provider-model").value = catalog.model.startsWith(row.name + "/")
    ? catalog.model
    : row.name + "/";
  const models = new Set(row.models || []);
  if (catalog.model.startsWith(row.name + "/")) models.add(catalog.model);
  $("provider-model-options").replaceChildren(
    ...[...models].map((value) => node("option", { value })),
  );
  $("provider-url").value = row.base_url || "";
  $("provider-format").value = row.api_format || "openai-compatible";
  $("provider-env").value = row.api_key_env || "";
  $("provider-key").value = "";
  $("provider-auth").checked = row.auth_required;
  $("key-state").textContent =
    row.name === "codex"
      ? row.account_signed_in
        ? "Official Codex CLI account is signed in; requests use that account, no API key"
        : "No official Codex sign-in detected; use the Codex panel below to sign in"
      : row.key_configured
        ? "A saved or environment key is configured; its value stays private"
        : "No stored or environment key detected";
  for (const id of [
    "provider-url",
    "provider-key",
    "provider-env",
    "provider-auth",
  ])
    $(id).disabled = row.name === "bedrock" || row.name === "codex";
  renderCards();
}
function renderCards() {
  $("provider-cards").replaceChildren(
    ...catalog.providers.map((row) =>
      node(
        "button",
        {
          class: "provider-card" + (row.name === selected ? " active" : ""),
          type: "button",
          onclick: () => fill(row),
        },
        node(
          "span",
          { class: "provider-icon" },
          row.name.slice(0, 2).toUpperCase(),
        ),
        node(
          "span",
          {},
          node("strong", {}, row.name),
          node("small", {}, row.api_format),
        ),
        node(
          "span",
          { class: "tag neutral" },
          row.name === "codex"
            ? row.account_signed_in
              ? "SIGNED IN"
              : "SIGN-IN REQUIRED"
            : row.key_configured
              ? "KEY SET"
              : !row.auth_required
                ? "LOCAL / CLI"
                : "API KEY",
        ),
      ),
    ),
  );
}
export async function loadProviders() {
  catalog = await gateway.request("providers.list");
  state.model = catalog.model;
  $("model").value = catalog.model;
  const options = new Set([catalog.model]);
  for (const item of catalog.providers)
    for (const model of item.models || []) options.add(model);
  $("model-options").replaceChildren(
    ...[...options].filter(Boolean).map((value) => node("option", { value })),
  );
  const row =
    catalog.providers.find((row) => row.name === selected) ||
    catalog.providers.find((row) => row.selected) ||
    catalog.providers[0];
  if (row) fill(row);
  renderProviderSummary(catalog);
}
export function initProviders(rpc) {
  gateway = rpc;
  $("new-provider").onclick = () => {
    const row = {
      name: "custom",
      base_url: "",
      api_format: "openai-compatible",
      api_key_env: "CUSTOM_API_KEY",
      auth_required: true,
      key_configured: false,
    };
    if (!catalog.providers.some((item) => item.name === "custom"))
      catalog.providers.push(row);
    fill(row);
    $("provider-name").focus();
  };
  $("provider-form").onsubmit = async (event) => {
    event.preventDefault();
    if (!gateway.ready || state.busy) {
      toast("Connect the gateway and wait for the current run to finish", true);
      return;
    }
    const submit = event.submitter || $("provider-form").querySelector('button[type="submit"]');
    if (submit) submit.disabled = true;
    const name = $("provider-name").value.trim();
    const provider = {
      base_url: $("provider-url").value.trim() || null,
      api_key: $("provider-key").value,
      api_key_env: $("provider-env").value.trim() || null,
      api_format: $("provider-format").value,
      auth_required: $("provider-auth").checked,
    };
    try {
      await gateway.request("providers.configure", {
        name,
        provider,
        model: $("provider-model").value.trim(),
      });
      $("provider-key").value = "";
      selected = name;
      await loadProviders();
      toast("Provider configuration saved");
      log("Provider settings saved: " + name);
    } catch (error) {
      toast(error.message, true);
    } finally {
      if (submit) submit.disabled = false;
    }
  };
  $("test-provider").onclick = async () => {
    if (!gateway.ready || state.busy) {
      toast("Connect the gateway and wait for the current model request to finish", true);
      return;
    }
    const model = $("provider-model").value.trim();
    if (!/^[^/\s]+\/[^\s]+$/.test(model)) {
      toast("Enter the actual provider/model ID", true);
      return;
    }
    const statusEl = $("provider-test-result");
    const testSessionId = "provider-test-" + identifier();
    const started = performance.now();
    let output = "";
    let testSucceeded = false;
    statusEl.textContent = `Testing ${model} in an isolated temporary session…`;
    $("test-provider").disabled = true;
    try {
      await gateway.request(
        "agent.send",
        {
          session_id: testSessionId,
          model,
          message: "What is 7 plus 8? Reply with just the number.",
        },
        (event) => {
          if (event.method === "agent.delta") output += event.params.delta;
        },
      );
      if (!output.trim()) {
        throw Error("The provider completed without returning any text");
      }
      const elapsed = Math.round(performance.now() - started);
      statusEl.textContent = `Response received (${elapsed} ms): ${output.trim()}`;
      testSucceeded = true;
      log(`Provider test succeeded: ${model} (${elapsed} ms)`);
    } catch (error) {
      statusEl.textContent = `Test failed: ${error.message}`;
      toast(error.message, true);
    } finally {
      try {
        const cleanup = await gateway.request("sessions.delete", {
          session_id: testSessionId,
        });
        if (testSucceeded && cleanup.deleted !== true) {
          const message = "Temporary provider test session was not found during cleanup";
          statusEl.textContent += ` · Cleanup warning: ${message}`;
          log(message);
        }
      } catch (error) {
        const message = `Temporary provider test session cleanup failed: ${error.message}`;
        statusEl.textContent += ` · Cleanup warning: ${error.message}`;
        log(message);
      } finally {
        $("test-provider").disabled = false;
      }
    }
  };
  $("codex-status").onclick = async () => {
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    const button = $("codex-status");
    button.disabled = true;
    try {
      const value = await gateway.request("auth.status", { provider: "codex" });
      $("codex-state").textContent =
        value.status === "signed_in"
          ? `${value.message} — select the codex provider and a model ID your account supports to use it.`
          : value.message || value.status;
      log("Checked official Codex login state");
      await loadProviders();
    } catch (error) {
      $("codex-state").textContent = error.message;
      toast(error.message, true);
    } finally {
      button.disabled = false;
    }
  };
  $("codex-login").onclick = async () => {
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    const button = $("codex-login");
    button.disabled = true;
    try {
      const value = await gateway.request("auth.login", { provider: "codex" });
      if (value.running) {
        $("codex-state").textContent = value.message;
        toast("Complete sign-in in your browser, then press Check status.");
      } else {
        $("codex-state").textContent = `${value.message} — select the codex provider and a model ID your account supports to use it.`;
        toast(value.message);
        const row = catalog.providers.find((item) => item.name === "codex");
        if (row) fill(row);
      }
      log("Requested official Codex browser login");
      await loadProviders();
    } catch (error) {
      $("codex-state").textContent = error.message;
      toast(error.message, true);
    } finally {
      button.disabled = false;
    }
  };
}
