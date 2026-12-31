import { $, node, toast } from "../core/dom.js";
import { log } from "../core/state.js";

let gateway;
let overview = null;

const STATUS_LABEL = {
  healthy: "Healthy",
  rate_limited: "Rate limited",
  invalid_credentials: "Invalid key",
  unreachable: "Unreachable",
  no_key: "No key",
};

function quotaText(snapshot) {
  const parts = [];
  if (snapshot.remaining_requests != null) {
    parts.push(
      `${snapshot.remaining_requests}${snapshot.limit_requests != null ? "/" + snapshot.limit_requests : ""} req`,
    );
  }
  if (snapshot.remaining_tokens != null) {
    parts.push(
      `${snapshot.remaining_tokens}${snapshot.limit_tokens != null ? "/" + snapshot.limit_tokens : ""} tok`,
    );
  }
  if (snapshot.reset_secs != null) parts.push(`reset ${snapshot.reset_secs}s`);
  if (!parts.length) parts.push(`${snapshot.latency_ms} ms`);
  return parts.join(" · ");
}

function render() {
  if (!overview) return;
  const byProvider = new Map((overview.snapshots || []).map((row) => [row.provider, row]));
  const rows = (overview.catalog || []).map((item) => {
    const snapshot = byProvider.get(item.provider);
    const status = snapshot?.status || "no_key";
    const hasKey = (overview.keys || []).some((entry) => entry.provider === item.provider);
    return node(
      "div",
      { class: "quota-row" },
      node("div", { class: "quota-name" }, item.label),
      node(
        "span",
        {
          class:
            "tag " +
            (status === "healthy"
              ? "positive"
              : status === "no_key"
                ? "neutral"
                : "warn"),
        },
        STATUS_LABEL[status] || status,
      ),
      node("div", { class: "quota-meta" }, snapshot ? quotaText(snapshot) : hasKey ? "Not probed yet" : "Add a key to probe"),
      node(
        "div",
        { class: "quota-actions" },
        node(
          "a",
          { href: item.console_url, target: "_blank", rel: "noopener noreferrer", class: "quota-link" },
          "Get key",
        ),
      ),
    );
  });
  $("quota-table").replaceChildren(...rows);

  const select = $("quota-provider");
  const previous = select.value;
  select.replaceChildren(
    ...(overview.catalog || [])
      .filter((item) => item.free_tier_available && item.provider !== "ollama")
      .map((item) => node("option", { value: item.provider }, item.label)),
  );
  if (previous && [...select.options].some((option) => option.value === previous)) {
    select.value = previous;
  }

  $("quota-keys").replaceChildren(
    ...(overview.keys || []).map((entry) =>
      node(
        "div",
        { class: "quota-key-row" },
        node("span", {}, `${entry.provider} · ${entry.key_id}`),
        node(
          "button",
          {
            type: "button",
            class: "button secondary small",
            onclick: () =>
              gateway
                .request("quota.remove", { provider: entry.provider })
                .then(() => {
                  $("quota-api-key").value = "";
                  toast(`Removed ${entry.provider} key`);
                  return loadQuota();
                })
                .catch((error) => toast(error.message, true)),
          },
          "Remove",
        ),
      ),
    ),
  );
  if (!(overview.keys || []).length) {
    $("quota-keys").appendChild(
      node("p", { class: "empty-note" }, "No encrypted keys stored yet."),
    );
  }
  const route = overview.auto_route || {};
  $("quota-route").textContent = route.error
    ? `Auto route: ${route.error}`
    : route.model
      ? `Current auto route: ${route.model}. Set agent.model to "auto" to use quota-aware failover.`
      : `Auto routing is disabled. Set agent.model to "auto" and enable router.enabled with candidates.`;
}

export function initQuota(client) {
  gateway = client;
  $("quota-probe").onclick = () =>
    gateway
      .request("quota.probe", {})
      .then((result) => {
        overview = { ...(overview || {}), snapshots: result.snapshots || [] };
        render();
        toast("Quota probe complete");
        log("Provider quota probe complete");
      })
      .catch((error) => toast(error.message, true));
  $("quota-key-form").onsubmit = async (event) => {
    event.preventDefault();
    const provider = $("quota-provider").value;
    const api_key = $("quota-api-key").value;
    try {
      const result = await gateway.request("quota.set", { provider, api_key });
      $("quota-api-key").value = "";
      toast(`Encrypted ${result.provider} key (${result.key_id})`);
      log(`Stored encrypted key for ${result.provider}`);
      await loadQuota();
    } catch (error) {
      toast(error.message, true);
    }
  };
}

export async function loadQuota() {
  if (!gateway?.ready) return;
  overview = await gateway.request("quota.list", {});
  render();
}
