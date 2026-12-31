import { $, node, toast, identifier } from "../core/dom.js";
import { state, log } from "../core/state.js";
import { renderProviderSummary } from "./overview.js";

let gateway;
let catalog = { providers: [], model: "" };
let selected = "";
let modelState = {
  provider: "",
  models: [],
  recommended: "",
  source: "",
  error: "",
  loading: false,
};

const MODEL_RENDER_LIMIT = 5;
const KEY_PREFIXES = ["sk-proj-", "sk-svcacct-", "sk-admin-", "sk-ant-", "sk-or-v1-", "sk-or-", "sk-", "gsk_", "AIza", "csk-", "xai-", "tgp_v1_"];

/** True when a value looks like a pasted provider API key, never a model ID. */
export function looksLikeApiKey(value) {
  const text = String(value || "").trim();
  return text.length >= 8 && KEY_PREFIXES.some((prefix) => text.startsWith(prefix));
}

const KEY_SOURCE_LABEL = {
  config: "saved in the configuration",
  environment: "read from the environment variable",
  vault: "stored in the encrypted local vault",
};

function activeProvider() {
  const name = catalog.model.includes("/") ? catalog.model.split("/")[0] : "";
  return (
    catalog.providers.find((row) => row.name === name) ||
    catalog.providers.find((row) => row.selected) ||
    null
  );
}

function providerName(provider) {
  return catalog.providers.find((row) => row.name === provider)?.name || provider;
}

function statusTag(row) {
  if (row.name === "codex")
    return row.account_signed_in
      ? { text: "SIGNED IN", cls: "positive" }
      : { text: "SIGN-IN REQUIRED", cls: "warn" };
  if (row.key_configured) return { text: "KEY SET", cls: "positive" };
  if (!row.auth_required) return { text: "LOCAL / CLI", cls: "neutral" };
  return { text: "API KEY", cls: "warn" };
}

function fill(row) {
  selected = row.name;
  $("provider-name-label").textContent = row.name.toUpperCase();
  $("provider-name").value = row.name;
  const activeModel =
    catalog.model.startsWith(row.name + "/") && !looksLikeApiKey(catalog.model.slice(row.name.length + 1))
      ? catalog.model
      : "";
  $("provider-model").value = activeModel || row.name + "/";
  const models = new Set((row.models || []).filter((model) => !looksLikeApiKey(model)));
  if (activeModel) models.add(activeModel);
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
        ? "Official Codex CLI account is signed in; requests use that account, no API key."
        : "No official Codex sign-in detected; use the Codex panel to sign in."
      : row.key_configured
        ? `A key is configured (${KEY_SOURCE_LABEL[row.key_source] || "saved"}); its value stays private and is never shown.`
        : "No stored or environment key detected yet.";
  for (const id of ["provider-url", "provider-key", "provider-env", "provider-auth"])
    $(id).disabled = row.name === "bedrock" || row.name === "codex";
  renderCards();
  if (modelState.provider !== row.name) {
    const listed = (row.models || [])
      .filter((model) => model.startsWith(row.name + "/"))
      .map((model) => model.slice(row.name.length + 1));
    modelState = {
      provider: row.name,
      models: listed,
      recommended: listed[0] || "",
      source: listed.length ? "catalog" : "",
      error: "",
      loading: false,
    };
    renderModelPanel();
  }
}

function renderCards() {
  $("provider-cards").replaceChildren(
    ...catalog.providers.map((row) => {
      const tag = statusTag(row);
      return node(
        "button",
        {
          class: "provider-card" + (row.name === selected ? " active" : ""),
          type: "button",
          onclick: () => {
            fill(row);
            if (
              row.name !== "codex" &&
              row.name !== "bedrock" &&
              (row.key_configured || !row.auth_required)
            )
              refreshModels(row.name, { silent: true });
          },
        },
        node("span", { class: "provider-icon" }, row.name.slice(0, 2).toUpperCase()),
        node(
          "span",
          { class: "provider-card-text" },
          node("strong", {}, row.name),
          node("small", {}, row.api_format),
        ),
        node("span", { class: "tag " + tag.cls }, tag.text),
      );
    }),
  );
}

function switchSummaryText() {
  if (modelState.loading) return "On · checking live list…";
  if (modelState.models.length)
    return `On · ${modelState.models.length} live model${modelState.models.length === 1 ? "" : "s"}`;
  if (modelState.error) return "On · live list unavailable";
  return "On · no live list yet";
}

function renderSwitchSummary() {
  const el = $("summary-switch");
  if (el) el.textContent = switchSummaryText();
}

function renderSummary() {
  const active = catalog.model || "Not configured";
  const ready = catalog.providers.filter(
    (row) => row.key_configured || !row.auth_required,
  ).length;
  const connected = catalog.providers.filter((row) => row.key_configured).length;
  $("provider-summary-strip").replaceChildren(
    node(
      "div",
      { class: "summary-chip" },
      node("span", { class: "summary-chip-label" }, "ACTIVE MODEL"),
      node("strong", {}, active),
    ),
    node(
      "div",
      { class: "summary-chip" },
      node("span", { class: "summary-chip-label" }, "KEYS CONFIGURED"),
      node("strong", {}, String(connected)),
    ),
    node(
      "div",
      { class: "summary-chip" },
      node("span", { class: "summary-chip-label" }, "READY PROVIDERS"),
      node("strong", {}, `${ready} of ${catalog.providers.length}`),
    ),
    node(
      "div",
      { class: "summary-chip" },
      node("span", { class: "summary-chip-label" }, "AUTO MODEL SWITCH"),
      node("strong", { id: "summary-switch" }, switchSummaryText()),
    ),
  );
}

function renderModelActive() {
  const provider = activeProvider();
  const active = catalog.model || "Not configured";
  const broken = active.includes("/") && looksLikeApiKey(active.slice(active.indexOf("/") + 1));
  const ready = Boolean(provider && (provider.key_configured || !provider.auth_required));
  $("model-active").replaceChildren(
    node(
      "div",
      { class: "model-active-card" },
      node("span", { class: "model-active-label" }, "ACTIVE MODEL"),
      node("strong", { class: "model-active-id" }, active),
      node(
        "span",
        { class: "tag " + (broken ? "warn" : ready ? "positive" : "warn") },
        broken ? "INVALID CONFIG" : ready ? "AUTO-SWITCH ON" : "NOT READY",
      ),
    ),
  );
}

function renderModelList() {
  const provider = modelState.provider || activeProvider()?.name || "";
  const query = ($("model-search").value || "").trim().toLowerCase();
  const count = $("model-panel-count");
  if (modelState.loading) {
    count.textContent = "LOADING…";
    count.className = "tag neutral";
  } else if (!modelState.models.length) {
    count.textContent = modelState.error ? "UNAVAILABLE" : "NOT LOADED";
    count.className = modelState.error ? "tag warn" : "tag neutral";
  }
  if (modelState.loading && !modelState.models.length) {
    $("model-list").replaceChildren(
      node("p", { class: "empty-note" }, `Loading live models for ${providerName(provider)}…`),
    );
    return;
  }
  if (modelState.error && !modelState.models.length) {
    $("model-list").replaceChildren(
      node("p", { class: "empty-note model-error" }, modelState.error),
    );
    return;
  }
  if (!modelState.models.length) {
    $("model-list").replaceChildren(
      node(
        "p",
        { class: "empty-note" },
        "No live model list loaded yet. Connect a provider with your API key to fetch it.",
      ),
    );
    return;
  }
  const filtered = modelState.models.filter((model) =>
    model.toLowerCase().includes(query),
  );
  const shown = filtered.slice(0, MODEL_RENDER_LIMIT);
  if (!modelState.loading) {
    if (!filtered.length) {
      count.textContent = "NO MATCH";
      count.className = "tag neutral";
    } else if (
      filtered.length !== modelState.models.length ||
      filtered.length > shown.length
    ) {
      count.textContent = `${shown.length} OF ${filtered.length} MODELS`;
      count.className = "tag neutral";
    } else {
      count.textContent = `${filtered.length} LIVE MODEL${filtered.length === 1 ? "" : "S"}`;
      count.className = "tag positive";
    }
  }
  const rows = shown.map((model) => {
    const qualified = `${provider}/${model}`;
    const isActive = qualified === catalog.model;
    const isRecommended = model === modelState.recommended;
    return node(
      "div",
      { class: "model-row" + (isActive ? " active" : "") },
      node("div", { class: "model-id" }, node("strong", {}, model)),
      node(
        "div",
        { class: "model-badges" },
        isActive ? node("span", { class: "tag positive" }, "ACTIVE") : null,
        isRecommended && !isActive
          ? node("span", { class: "tag accent" }, "RECOMMENDED")
          : null,
      ),
      node(
        "button",
        {
          type: "button",
          class: "button secondary small",
          disabled: isActive || state.busy ? "disabled" : false,
          onclick: () => switchModel(qualified),
        },
        isActive ? "In use" : "Use model",
      ),
    );
  });
  const children = [...rows];
  if (!filtered.length) {
    children.push(
      node("p", { class: "empty-note" }, `No model matches "${query}".`),
    );
  }
  $("model-list").replaceChildren(...children);
}

function renderModelPanel() {
  renderModelActive();
  renderModelList();
  renderSwitchSummary();
}

async function refreshModels(provider, { silent = false } = {}) {
  if (!gateway?.ready || !provider) return;
  if (provider === "codex" || provider === "bedrock") {
    modelState = {
      provider,
      models: [],
      recommended: "",
      source: "",
      error:
        provider === "codex"
          ? "Codex uses your signed-in ChatGPT account models. Sign in below, then pick a model in Advanced settings."
          : "Bedrock uses AWS CLI model IDs. Configure it in Advanced settings.",
      loading: false,
    };
    renderModelPanel();
    return;
  }
  if (modelState.provider === provider && modelState.loading) return;
  modelState = { ...modelState, provider, loading: true, error: "" };
  renderModelPanel();
  try {
    const result = await gateway.request("providers.models", { provider });
    if (modelState.provider !== provider) return;
    modelState = {
      provider,
      models: result.models || [],
      recommended: result.recommended || "",
      source: result.source || "live",
      error: "",
      loading: false,
    };
    renderModelPanel();
    if (!silent)
      log(`Fetched ${modelState.models.length} live models for ${provider}`);
  } catch (error) {
    if (modelState.provider !== provider) return;
    modelState = {
      provider,
      models: [],
      recommended: "",
      source: "",
      error: error.message,
      loading: false,
    };
    renderModelPanel();
    if (!silent) toast(error.message, true);
  }
}

async function switchModel(qualified) {
  if (!gateway.ready || state.busy) {
    toast("Connect the gateway and wait for the current run to finish", true);
    return;
  }
  const provider = qualified.split("/")[0];
  try {
    await gateway.request("providers.configure", {
      name: provider,
      provider: {},
      model: qualified,
    });
    toast(`Active model switched to ${qualified}`);
    log(`Active model switched: ${qualified}`);
    await loadProviders({ skipModelRefresh: true });
  } catch (error) {
    toast(error.message, true);
  }
}

function renderQuickSuccess(result) {
  const steps = [
    [
      "Provider detected",
      `${result.label || result.provider} (${result.provider}) · ${result.base_url}`,
    ],
    [
      "Key verified & models fetched",
      `${result.count} live chat models from the provider's own API`,
    ],
    [
      result.model_source === "requested"
        ? "Requested model selected"
        : "Best model selected automatically",
      result.model,
    ],
    [
      "Saved",
      "Applies to the next request; the key stays local and is never returned by the UI.",
    ],
  ];
  $("quick-hints").hidden = true;
  $("quick-steps").hidden = false;
  $("quick-steps").replaceChildren(
    ...steps.map(([title, detail]) =>
      node(
        "li",
        { class: "quick-step done" },
        node("span", { class: "quick-step-dot" }, "✓"),
        node(
          "span",
          { class: "quick-step-text" },
          node("strong", {}, title),
          node("small", {}, detail),
        ),
      ),
    ),
  );
  const box = $("quick-result");
  box.hidden = false;
  box.className = "quick-result success";
  box.textContent = `${result.label || result.provider} is connected. Active model: ${result.model}. Automatic model switching is ready with ${result.count} live models.`;
}

export async function loadProviders({ skipModelRefresh = false } = {}) {
  catalog = await gateway.request("providers.list");
  state.model = catalog.model;
  $("model").value = catalog.model;
  const options = new Set([catalog.model]);
  for (const item of catalog.providers)
    for (const model of item.models || [])
      if (!looksLikeApiKey(model)) options.add(model);
  $("model-options").replaceChildren(
    ...[...options].filter((value) => value && !looksLikeApiKey(value)).map((value) => node("option", { value })),
  );
  const row =
    catalog.providers.find((item) => item.name === selected) ||
    catalog.providers.find((item) => item.selected) ||
    catalog.providers[0];
  if (row) fill(row);
  renderProviderSummary(catalog);
  renderSummary();
  renderModelPanel();
  const active = activeProvider();
  if (
    !skipModelRefresh &&
    active &&
    active.name !== "codex" &&
    active.name !== "bedrock" &&
    (active.key_configured || !active.auth_required)
  )
    refreshModels(active.name, { silent: true });
}

export function initProviders(rpc) {
  gateway = rpc;
  const resetQuickFeedback = () => {
    if ($("quick-connect-button").disabled) return;
    $("quick-result").hidden = true;
    $("quick-steps").hidden = true;
    $("quick-hints").hidden = false;
  };
  $("quick-api-key").oninput = resetQuickFeedback;
  $("quick-provider").onchange = resetQuickFeedback;
  $("quick-form").onsubmit = async (event) => {
    event.preventDefault();
    if (!gateway.ready || state.busy) {
      toast("Connect the gateway and wait for the current run to finish", true);
      return;
    }
    const providerHint = $("quick-provider").value;
    const apiKey = $("quick-api-key").value.trim();
    if (!apiKey && !["ollama", "lmstudio"].includes(providerHint)) {
      toast("Paste your API key first", true);
      $("quick-api-key").focus();
      return;
    }
    const button = $("quick-connect-button");
    button.disabled = true;
    $("quick-status").textContent =
      "Detecting provider, verifying key and fetching live models…";
    $("quick-result").hidden = true;
    $("quick-steps").hidden = true;
    try {
      const params = { api_key: apiKey };
      if (providerHint && providerHint !== "auto") params.provider = providerHint;
      const result = await gateway.request("providers.autoconfigure", params);
      $("quick-api-key").value = "";
      selected = result.provider;
      modelState = {
        provider: result.provider,
        models: result.models || [],
        recommended: result.recommended || "",
        source: "live",
        error: "",
        loading: false,
      };
      renderQuickSuccess(result);
      toast(`${result.label || result.provider} connected · ${result.model}`);
      log(
        `One-key connect: ${result.provider} → ${result.model} (${result.count} live models)`,
      );
      await loadProviders({ skipModelRefresh: true });
    } catch (error) {
      const box = $("quick-result");
      box.hidden = false;
      box.className = "quick-result error";
      box.textContent = error.message;
      $("quick-hints").hidden = true;
      toast(error.message, true);
      log("One-key connect failed: " + error.message);
    } finally {
      $("quick-status").textContent = "";
      button.disabled = false;
    }
  };
  $("models-refresh").onclick = () => {
    if (!gateway.ready) {
      toast("Connect to the gateway first", true);
      return;
    }
    const provider = modelState.provider || activeProvider()?.name;
    if (!provider) {
      toast("Connect a provider first", true);
      return;
    }
    refreshModels(provider);
  };
  $("model-search").oninput = () => renderModelList();
  $("new-provider").onclick = () => {
    const advanced = $("advanced-settings");
    if (advanced) advanced.open = true;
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
    const submit =
      event.submitter ||
      $("provider-form").querySelector('button[type="submit"]');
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
      modelState = { ...modelState, provider: "" };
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
    if (looksLikeApiKey(model.slice(model.indexOf("/") + 1))) {
      toast(
        "That looks like an API key, not a model ID. Paste the key into the API key field.",
        true,
      );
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
          const message =
            "Temporary provider test session was not found during cleanup";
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
          ? `${value.message} — select the codex provider in Advanced settings and pick a model your account supports.`
          : value.message || value.status;
      log("Checked official Codex login state");
      await loadProviders({ skipModelRefresh: true });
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
        $("codex-state").textContent = `${value.message} — select the codex provider in Advanced settings and pick a model your account supports.`;
        toast(value.message);
        const row = catalog.providers.find((item) => item.name === "codex");
        if (row) fill(row);
      }
      log("Requested official Codex browser login");
      await loadProviders({ skipModelRefresh: true });
    } catch (error) {
      $("codex-state").textContent = error.message;
      toast(error.message, true);
    } finally {
      button.disabled = false;
    }
  };
}
