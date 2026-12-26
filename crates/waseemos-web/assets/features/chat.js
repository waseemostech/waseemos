import { $, node, toast, identifier, sessionLabels } from "../core/dom.js";
import { state, busy, log, navigate } from "../core/state.js";
import { renderText } from "./markdown.js";
const titles = new Map();
const welcome = $("messages").querySelector(".chat-welcome").cloneNode(true);
function showWelcome() {
  $("messages").closest(".conversation").classList.add("is-empty");
  $("messages").replaceChildren(welcome.cloneNode(true));
}
let gateway,
  historyVersion = 0;
function clearContext() {
  const panel = $("context-status");
  if (!panel) return;
  panel.hidden = true;
  panel.textContent = "";
  panel.removeAttribute("title");
  panel.removeAttribute("data-status");
}
function renderContext(report) {
  const panel = $("context-status");
  if (!panel || !report) return;
  const active = (report.active_skills || []).map((skill) => skill.name);
  const apiUsage =
    report.provider_input_tokens == null
      ? "API usage not reported yet"
      : `API reported ${report.provider_input_tokens} in / ${report.provider_output_tokens ?? "?"} out`;
  panel.dataset.status = report.status || "safe";
  panel.textContent =
    `Context ~${report.estimated_total_tokens} / ${report.capacity_tokens} tokens (${Math.round(report.utilization_percent)}%, ${report.available_tokens} available) · ` +
    `${active.length} active skill${active.length === 1 ? "" : "s"}${active.length ? `: ${active.join(", ")}` : ""} · ${apiUsage}`;
  panel.title =
    `Prompt ${report.system_prompt_bytes} B · tools ${report.tool_schema_bytes} B · history ${report.history_bytes} B · skill bodies ${report.active_skill_bytes}/${report.skill_budget_bytes} B · cache ${report.cache_hits} hits / ${report.cache_misses} misses`;
  panel.hidden = false;
}
export function controls() {
  const disabled = !gateway?.ready || state.loading || state.busy;
  $("send").disabled = disabled || !$("input").value.trim();
  $("session").disabled = disabled;
  $("reset-session").disabled = disabled;
  $("delete-session").disabled = disabled;
  $("new").disabled = state.loading || state.busy;
  $("model").disabled = state.busy;
  $("attach").disabled = disabled;
  $("cancel").hidden = !state.busy;
  $("send").hidden = state.busy;
}
export function message(role, text, images = []) {
  $("messages").querySelector(".chat-welcome")?.remove();
  $("messages").closest(".conversation").classList.remove("is-empty");
  const content = node("div", { class: "message-content" });
  renderText(content, text);
  for (const image of images) {
    if (
      image.base64 &&
      ["image/png", "image/jpeg", "image/webp", "image/gif"].includes(
        image.media_type,
      )
    )
      content.append(
        node("img", {
          src: "data:" + image.media_type + ";base64," + image.base64,
          alt: "Attached image",
        }),
      );
  }
  const article = node(
    "article",
    { class: "message " + role },
    node(
      "div",
      { class: "message-header" },
      role === "user" ? "You" : role === "error" ? "Error" : "WaseemOS",
    ),
    content,
  );
  $("messages").append(article);
  return content;
}
function scroll() {
  const area = $("messages");
  area.scrollTop = area.scrollHeight;
}
function renderSessions() {
  const ids = Array.from(new Set([...state.sessions, state.session]));
  const labels = sessionLabels(ids);
  const rawNames = ids.map((id) => titles.get(id) || labels.get(id));
  const counts = new Map();
  for (const name of rawNames) counts.set(name, (counts.get(name) || 0) + 1);
  const displayName = (id) => {
    const base = titles.get(id) || labels.get(id);
    if (counts.get(base) > 1 && titles.has(id)) {
      const suffix = labels.get(id).split(" · ").pop();
      return `${base} · ${suffix}`;
    }
    return base;
  };
  $("session").replaceChildren(
    ...ids.map((id) => new Option(displayName(id), id)),
  );
  $("session").value = state.session;
  $("session-list").replaceChildren(
    ...ids.map((id) =>
      node(
        "button",
        {
          class: "session-item" + (id === state.session ? " active" : ""),
          type: "button",
          title: id,
          onclick: () => select(id),
        },
        displayName(id),
      ),
    ),
  );
}
export function clearSessionState() {
  ++historyVersion;
  clearContext();
  state.sessions = [];
  state.session = "main";
  state.images = [];
  titles.clear();
  $("input").value = "";
  resizeComposer();
  renderAttachments();
  showWelcome();
  $("session").replaceChildren();
  $("session-list").replaceChildren();
  controls();
}
export async function refreshSessions() {
  const socket = gateway.socket;
  const ids = await gateway.request("sessions.list");
  if (socket !== gateway.socket) return;
  state.sessions = ids;
  renderSessions();
}
export async function loadHistory() {
  const socket = gateway.socket;
  const version = ++historyVersion;
  const id = state.session;
  const rows = await gateway.request("sessions.history", { session_id: id });
  if (
    socket !== gateway.socket ||
    version !== historyVersion ||
    state.session !== id
  )
    return;
  showWelcome();
  let title = "";
  for (const row of rows) {
    if (!["user", "assistant"].includes(row.role)) continue;
    const text = (row.content || [])
      .filter((block) => block.type === "text")
      .map((block) => block.text)
      .join("");
    const images = (row.content || []).filter(
      (block) => block.type === "image",
    );
    if (text || images.length) message(row.role, text, images);
    if (!title && row.role === "user" && text) title = text.slice(0, 36);
  }
  if (title) titles.set(id, title);
  renderSessions();
  scroll();
}
async function select(id) {
  if (state.busy || state.loading || !gateway.ready) return;
  clearContext();
  state.session = id;
  navigate("chat");
  try {
    state.loading = true;
    controls();
    await loadHistory();
  } catch (error) {
    toast(error.message, true);
  } finally {
    state.loading = false;
    controls();
  }
}
export function newChat() {
  if (state.busy || state.loading) return;
  clearContext();
  ++historyVersion;
  state.session = identifier();
  $("input").value = "";
  resizeComposer();
  state.images = [];
  renderAttachments();
  showWelcome();
  renderSessions();
  navigate("chat");
  $("input").focus();
}
export async function send(text, model = null) {
  if (!gateway.ready || state.loading || state.busy || !text.trim()) return;
  const socket = gateway.socket;
  const images = state.images.splice(0);
  renderAttachments();
  titles.set(state.session, text.slice(0, 36));
  message("user", text, images);
  const reply = message("assistant", "");
  let output = "",
    thinking = false,
    scheduled = false;
  const draw = () => {
    scheduled = false;
    if (!output && thinking) {
      reply.replaceChildren(
        node("span", { class: "thinking-indicator" }, "Thinking…"),
      );
    } else {
      renderText(reply, output);
    }
    scroll();
  };
  busy(true);
  controls();
  log("Agent request started · " + (model || $("model").value || state.model));
  const params = { message: text, session_id: state.session };
  const selected = model || $("model").value.trim();
  if (selected) params.model = selected;
  if (images.length)
    params.images = images.map(({ base64, media_type }) => ({
      base64,
      media_type,
    }));
  try {
    await gateway.request("agent.send", params, (event) => {
      if (event.method === "agent.thinking") {
        if (!output && !thinking) {
          thinking = true;
          draw();
        }
      } else if (event.method === "agent.delta") {
        thinking = false;
        output += event.params.delta;
        if (!scheduled) {
          scheduled = true;
          requestAnimationFrame(draw);
        }
      } else if (event.method === "agent.context") {
        renderContext(event.params);
      } else if (event.method === "agent.tool")
        log(
          (event.params.is_error ? "Tool failed: " : "Tool completed: ") +
            event.params.name,
        );
    });
    thinking = false;
    draw();
    log("Agent response completed and persisted");
    await refreshSessions();
  } catch (error) {
    if (socket === gateway.socket) {
      message("error", error.message);
      log("Agent request failed: " + error.message);
    }
  } finally {
    if (socket === gateway.socket) {
      busy(false);
      controls();
      $("input").focus();
      scroll();
    }
  }
}
export async function addImage(file) {
  if (state.images.length >= 4) throw Error("Attach at most four images");
  if (!file.type.startsWith("image/") || file.size > 16 * 1024 * 1024)
    throw Error("Choose an image up to 16 MiB");
  const bitmap = await createImageBitmap(file);
  try {
    const scale = Math.min(1, 1024 / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const data = canvas.toDataURL("image/jpeg", 0.82);
    const base64 = data.split(",")[1];
    if (
      state.images.reduce(
        (n, image) => n + image.base64.length,
        base64.length,
      ) >
      1024 * 1024
    )
      throw Error("Combined image payload exceeds 1 MiB; use smaller images");
    state.images.push({ name: file.name, media_type: "image/jpeg", base64 });
    renderAttachments();
  } finally {
    bitmap.close();
  }
}
export function addPreparedImage(image) {
  if (state.images.length >= 4) throw Error("Attach at most four images");
  if (
    state.images.reduce(
      (bytes, item) => bytes + item.base64.length,
      image.base64.length,
    ) >
    1024 * 1024
  )
    throw Error("Combined image payload exceeds 1 MiB; use smaller images");
  state.images.push(image);
  renderAttachments();
  navigate("chat");
}
function renderAttachments() {
  $("attachments").replaceChildren(
    ...state.images.map((image, index) =>
      node(
        "div",
        { class: "attachment" },
        node("img", {
          src: "data:" + image.media_type + ";base64," + image.base64,
          alt: image.name || "Image attachment",
        }),
        node(
          "button",
          {
            type: "button",
            "aria-label": "Remove attachment",
            onclick: () => {
              state.images.splice(index, 1);
              renderAttachments();
            },
          },
          "×",
        ),
      ),
    ),
  );
}
function resizeComposer() {
  const input = $("input");
  input.style.height = "auto";
  input.style.height = Math.min(input.scrollHeight, 220) + "px";
  controls();
}
export function initChat(rpc) {
  gateway = rpc;
  $("input").addEventListener("input", resizeComposer);
  $("chat").addEventListener("submit", (event) => {
    event.preventDefault();
    const text = $("input").value.trim();
    if (!text || state.busy || state.loading || !gateway.ready) return;
    $("input").value = "";
    resizeComposer();
    send(text);
  });
  $("input").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      $("chat").requestSubmit();
    }
  });
  $("new").onclick = newChat;
  $("overview-chat").onclick = newChat;
  $("session").onchange = () => select($("session").value);
  $("attach").onclick = () => $("image-input").click();
  $("image-input").onchange = async () => {
    for (const file of $("image-input").files) {
      try {
        await addImage(file);
      } catch (error) {
        toast(error.message, true);
      }
    }
    $("image-input").value = "";
  };
  $("cancel").onclick = async () => {
    if (!state.busy) return;
    $("cancel").disabled = true;
    try {
      const aborted = await gateway.sendAbort(state.session);
      if (aborted) {
        log("Agent abort requested cooperatively");
      } else if (state.busy) {
        gateway.disconnect();
        busy(false);
        log("Agent cancelled by closing its gateway connection");
        window.dispatchEvent(new Event("reconnect-requested"));
      }
    } finally {
      $("cancel").disabled = false;
    }
  };
  $("reset-session").onclick = async () => {
    if (state.busy || !confirm("Clear the actual stored conversation?")) return;
    try {
      await gateway.request("sessions.reset", { session_id: state.session });
      await loadHistory();
      log("Stored conversation cleared");
    } catch (error) {
      toast(error.message, true);
    }
  };
  $("delete-session").onclick = async () => {
    if (state.busy || !confirm("Delete this stored session?")) return;
    const deletedId = state.session;
    try {
      const result = await gateway.request("sessions.delete", {
        session_id: deletedId,
      });
      await refreshSessions();
      if (result.deleted) {
        log("Stored session deleted");
        newChat();
      } else {
        toast("Session was not found on the server; list refreshed");
      }
    } catch (error) {
      toast(error.message, true);
    }
  };
  window.addEventListener("busy-changed", controls);
  gateway.addEventListener("disconnected", controls);
  controls();
}
