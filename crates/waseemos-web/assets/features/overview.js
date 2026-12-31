import { $, node, time } from "../core/dom.js";
import { state } from "../core/state.js";
export function connection(online) {
  for (const id of ["connection-dot", "side-dot"])
    $(id).classList.toggle("online", online);
  $("side-status").textContent = online
    ? "Gateway connected"
    : "Gateway disconnected";
  $("runtime-live").textContent = online ? "ONLINE" : "OFFLINE";
  $("runtime-live").classList.toggle("neutral", !online);
  $("overview-service").textContent = online
    ? "GATEWAY CONNECTED"
    : "DISCONNECTED";
  $("settings-status").textContent = online ? "Connected" : "Disconnected";
  if (!online) {
    for (const id of [
      "uptime",
      "web-state",
      "session-count",
      "message-count",
      "token-count",
      "latency-value",
    ])
      $(id).textContent = "—";
    $("overview-model").textContent = "Awaiting gateway";
    $("footer-model").textContent = "YOUR WORKSPACE / YOUR CONTROL";
    $("side-uptime").textContent = "Connect to your local runtime";
    const canvasRow = $("canvas-row");
    if (canvasRow) canvasRow.hidden = true;
    const canvasLink = $("canvas-link");
    if (canvasLink) {
      canvasLink.hidden = true;
      canvasLink.removeAttribute("href");
      canvasLink.textContent = "";
    }
    const channelsEl = $("overview-channels");
    if (channelsEl) channelsEl.replaceChildren();
  }
}
export async function refreshStatus(gateway) {
  if (!gateway.ready) return;
  const start = performance.now();
  const status = await gateway.request("gateway.status");
  if (!gateway.ready) return;
  const latency = Math.round(performance.now() - start);
  state.status = status;
  state.latency.push(latency);
  state.latency = state.latency.slice(-48);
  $("gateway-address").textContent = location.host;
  $("settings-address").textContent = location.origin;
  $("uptime").textContent = time(status.uptime_secs);
  $("side-uptime").textContent = "Running for " + time(status.uptime_secs);
  $("version").textContent = "v" + status.version;
  $("settings-version").textContent = status.version;
  $("web-state").textContent = status.web_ui ? "Enabled" : "Disabled";
  const canvasRow = $("canvas-row");
  const canvasLink = $("canvas-link");
  if (canvasRow && canvasLink) {
    if (status.canvas_url) {
      canvasRow.hidden = false;
      canvasLink.hidden = false;
      canvasLink.href = status.canvas_url;
      canvasLink.textContent = status.canvas_url;
    } else {
      canvasRow.hidden = true;
      canvasLink.hidden = true;
      canvasLink.removeAttribute("href");
      canvasLink.textContent = "";
    }
  }
  const channelsEl = $("overview-channels");
  if (channelsEl) {
    const rows = Array.isArray(status.channels) ? status.channels : [];
    channelsEl.replaceChildren(
      ...rows.map((row) =>
        node(
          "span",
          { class: "tag" + (row.connected ? "" : " neutral") },
          `${row.channel}: ${row.connected ? "ONLINE" : "OFFLINE"}`,
        ),
      ),
    );
  }
  $("session-count").textContent =
    typeof status.sessions === "number" ? status.sessions : "—";
  $("message-count").textContent =
    typeof status.messages === "number" ? status.messages : "—";
  $("token-count").textContent =
    typeof status.reported_tokens === "number"
      ? status.reported_tokens.toLocaleString()
      : "—";
  $("latency-value").textContent = latency + " ms";
  $("overview-model").textContent = status.model;
  $("footer-model").textContent = status.model;
  state.model = status.model;
  if (!$("model").value) $("model").value = status.model;
  const max = Math.max(1, ...state.latency);
  const points = state.latency
    .map(
      (value, index) =>
        ((index * 320) / Math.max(1, state.latency.length - 1)).toFixed(1) +
        "," +
        (57 - (value / max) * 50).toFixed(1),
    )
    .join(" ");
  $("latency-line").setAttribute("points", points);
  connection(true);
}
export function renderActivity() {
  const rows = state.activity.map((event) =>
    node(
      "div",
      { class: "event-row" },
      node("span", { class: "event-time" }, event.time),
      node("span", { class: "event-text" }, event.text),
    ),
  );
  $("activity-list").replaceChildren(...rows);
  $("overview-activity").replaceChildren(
    ...state.activity
      .slice(0, 4)
      .map((event) =>
        node(
          "div",
          { class: "event-row" },
          node("span", { class: "event-time" }, event.time),
          node("span", { class: "event-text" }, event.text),
        ),
      ),
  );
}
export function renderProviderSummary(catalog) {
  const rows = catalog.providers.filter(
    (row) => row.configured || row.selected || row.key_configured,
  );
  $("overview-providers").replaceChildren(
    ...rows.map((row) =>
      node(
        "div",
        { class: "provider-mini" },
        node(
          "span",
          { class: "provider-icon" },
          row.name.slice(0, 2).toUpperCase(),
        ),
        node(
          "div",
          {},
          node("strong", {}, row.name),
          node("small", {}, row.selected ? catalog.model : row.api_format),
        ),
        node(
          "span",
          {
            class:
              "tag " +
              (row.selected
                ? "accent"
                : row.key_configured
                  ? "positive"
                  : !row.auth_required
                    ? "neutral"
                    : "warn"),
          },
          row.selected
            ? "ACTIVE"
            : row.key_configured
              ? "KEY SET"
              : !row.auth_required
                ? "NO KEY NEEDED"
                : "KEY NEEDED",
        ),
      ),
    ),
  );
  if (!rows.length)
    $("overview-providers").append(
      node(
        "p",
        { class: "empty-note" },
        "No explicit provider configuration. Choose a provider to get started.",
      ),
    );
}
