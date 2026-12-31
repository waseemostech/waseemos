import { initShell } from "./core/shell.js";
import { $, toast } from "./core/dom.js";
import { Gateway, reconnectDelay } from "./core/rpc.js";
import { state, navigate, busy, log } from "./core/state.js";
import {
  initChat,
  controls,
  refreshSessions,
  loadHistory,
  clearSessionState,
} from "./features/chat.js";
import { initProviders, loadProviders } from "./features/providers.js";
import { initQuota, loadQuota } from "./features/quota.js";
import { initPlugins, loadPlugins } from "./features/plugins.js";
import {
  connection,
  refreshStatus,
  renderActivity,
} from "./features/overview.js";
import { initAutomation, loadJobs } from "./features/automation.js";
import { initFiles, loadFiles } from "./features/files.js";
import { initSettings, loadConfig } from "./features/settings.js";
import { initAdapters, loadAdapters } from "./features/adapters.js";
initShell();
const gateway = new Gateway();
let generation = 0,
  polling = false;
let reconnectAttempts = 0,
  reconnectTimer = null,
  manualDisconnect = false,
  authRequired = false;
const MAX_RECONNECT_ATTEMPTS = 8;
function cancelReconnect() {
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
}
function scheduleReconnect() {
  if (
    manualDisconnect ||
    authRequired ||
    state.loading ||
    reconnectTimer
  )
    return;
  if (reconnectAttempts >= MAX_RECONNECT_ATTEMPTS) {
    toast("Gateway unreachable. Click Connect to retry.", true);
    return;
  }
  const delay = reconnectDelay(reconnectAttempts);
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connect(gateway.credentials, false);
  }, delay);
  status();
}
initChat(gateway);
initProviders(gateway);
initQuota(gateway);
initPlugins(gateway);
initAutomation(gateway);
initFiles(gateway);
initSettings(gateway);
initAdapters(gateway);
for (const button of document.querySelectorAll("#navigation [data-view]"))
  button.onclick = () => navigate(button.dataset.view);
for (const button of document.querySelectorAll("[data-go]"))
  button.onclick = () => navigate(button.dataset.go);
$("gateway-address").textContent = location.host;
$("settings-address").textContent = location.origin;
function status() {
  const ready = gateway.ready && !state.loading;
  document.body.dataset.connected = String(ready);
  $("status").textContent = reconnectTimer
    ? "Reconnecting…"
    : state.loading
      ? "Connecting…"
      : state.busy
        ? "Running…"
        : ready
          ? "Connected"
          : "Disconnected";
  $("connect").textContent = ready ? "Reconnect" : "Connect";
  $("connect").hidden = ready;
  connection(ready);
  controls();
}
async function connect(credentials = gateway.credentials, showError = true) {
  const current = ++generation;
  cancelReconnect();
  state.loading = true;
  busy(false);
  status();
  try {
    await gateway.connect(credentials);
    await refreshSessions();
    await loadHistory();
    await loadProviders();
    await refreshStatus(gateway);
    if (state.view === "automation") await loadJobs();
    if (state.view === "files") await loadFiles();
    if (state.view === "settings") await loadConfig();
    if (state.view === "plugins") await loadPlugins();
    if (state.view === "adapters") await loadAdapters();
    if (current !== generation) return;
    reconnectAttempts = 0;
    authRequired = false;
    $("auth-dialog").close();
    log("Authenticated connection to gateway established");
  } catch (error) {
    if (current !== generation) return;
    gateway.disconnect();
    const text = error.message.toLowerCase();
    const credentialError = [
      "credential",
      "unauthorized",
      "token_mismatch",
      "password_mismatch",
      "token_missing",
      "password_missing",
    ].some((marker) => text.includes(marker));
    if (credentialError) {
      authRequired = true;
      cancelReconnect();
      forgetCredentials();
      $("auth-dialog").showModal();
    }
    if (showError) toast(error.message, true);
    log("Gateway connection unavailable");
    reconnectAttempts++;
    if (!credentialError && !manualDisconnect) scheduleReconnect();
  } finally {
    if (current === generation) {
      state.loading = false;
      status();
    }
  }
}
$("connect").onclick = () => {
  if (gateway.ready) connect();
  else $("auth-dialog").showModal();
};
$("avatar").onclick = () => $("auth-dialog").showModal();
$("close-auth").onclick = () => $("auth-dialog").close();
const CREDENTIAL_KEY = "waseemos.web.credentials";
function savedCredentials() {
  try {
    const value = JSON.parse(localStorage.getItem(CREDENTIAL_KEY) || "null");
    return value && typeof value === "object" ? value : {};
  } catch {
    return {};
  }
}
function forgetCredentials() {
  localStorage.removeItem(CREDENTIAL_KEY);
}
$("sign-out").onclick = () => {
  manualDisconnect = true;
  authRequired = true;
  reconnectAttempts = 0;
  cancelReconnect();
  forgetCredentials();
  $("token").value = "";
  $("password").value = "";
  $("remember").checked = false;
  gateway.disconnect();
  clearSessionState();
  status();
  log("Signed out; remembered credentials cleared");
  $("auth-dialog").showModal();
};
$("connection").onsubmit = async (event) => {
  event.preventDefault();
  manualDisconnect = false;
  authRequired = false;
  reconnectAttempts = 0;
  cancelReconnect();
  const credentials = {
    token: $("token").value || null,
    password: $("password").value || null,
  };
  await connect(credentials);
  if (!gateway.ready) return;
  if ($("remember").checked)
    localStorage.setItem(CREDENTIAL_KEY, JSON.stringify(credentials));
  else forgetCredentials();
};
gateway.addEventListener("disconnected", () => {
  busy(false);
  state.status = null;
  status();
  if (!manualDisconnect && !authRequired && !state.loading) {
    reconnectAttempts = 0;
    scheduleReconnect();
  }
});
gateway.addEventListener("fault", (event) => toast(event.detail, true));
window.addEventListener("reconnect-requested", () => {
  manualDisconnect = false;
  authRequired = false;
  reconnectAttempts = 0;
  cancelReconnect();
  connect();
});
window.addEventListener("busy-changed", status);
window.addEventListener("activity-updated", renderActivity);
$("clear-activity").onclick = () => {
  state.activity = [];
  renderActivity();
};
window.addEventListener("hashchange", () => {
  const target = location.hash.slice(1);
  if (target && target !== state.view) navigate(target);
});
window.addEventListener("view-changed", async (event) => {
  if (!gateway.ready || state.loading) return;
  try {
    if (event.detail === "automation") await loadJobs();
    if (event.detail === "files") await loadFiles();
    if (event.detail === "quota") await loadQuota();
    if (event.detail === "settings") await loadConfig();
    if (event.detail === "plugins") await loadPlugins();
    if (event.detail === "adapters") await loadAdapters();
  } catch (error) {
    toast(error.message, true);
  }
});
document.addEventListener("keydown", (event) => {
  if (event.altKey && /^[1-9]$/.test(event.key)) {
    event.preventDefault();
    navigate(
      [
        "overview",
        "chat",
        "providers",
        "plugins",
        "automation",
        "files",
        "activity",
        "settings",
        "adapters",
      ][Number(event.key) - 1],
    );
  }
});
async function pollStatus() {
  if (document.hidden || !gateway.ready || state.loading || polling) return;
  polling = true;
  try {
    await refreshStatus(gateway);
    if (state.view === "adapters") await loadAdapters();
  } catch {
  } finally {
    polling = false;
  }
}
setInterval(pollStatus, 5000);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) pollStatus();
});
let credentials = {};
const hash = new URLSearchParams(location.hash.slice(1));
if (hash.has("auth")) {
  try {
    const encoded = hash.get("auth").replace(/-/g, "+").replace(/_/g, "/");
    const secret = new TextDecoder().decode(
      Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0)),
    );
    credentials = { token: secret, password: secret };
  } catch {
    toast("Gateway connection credential could not be decoded", true);
  }
  history.replaceState(null, "", location.pathname);
}
const requested = location.hash.slice(1);
if (
  [
    "overview",
    "chat",
    "providers",
    "quota",
    "plugins",
    "automation",
    "files",
    "activity",
    "settings",
    "adapters",
  ].includes(requested)
)
  navigate(requested);
else navigate("chat");
if (!credentials.token && !credentials.password) {
  const saved = savedCredentials();
  if (saved.token || saved.password) {
    credentials = {
      token: saved.token || null,
      password: saved.password || null,
    };
    $("token").value = saved.token || "";
    $("password").value = saved.password || "";
    $("remember").checked = true;
  }
}
connect(credentials, false);
renderActivity();
