export const $ = (id) => document.getElementById(id);
export function node(tag, attrs = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (key === "class") element.className = value;
    else if (key.startsWith("on") && typeof value === "function")
      element.addEventListener(key.slice(2), value);
    else if (value !== false && value != null) element.setAttribute(key, value);
  }
  for (const child of children.flat())
    if (child != null)
      element.append(
        child instanceof Node ? child : document.createTextNode(String(child)),
      );
  return element;
}
export function toast(message, error = false) {
  const container = $("toasts");
  const last = container.lastElementChild;
  if (
    last &&
    last.textContent === message &&
    last.classList.contains("error") === error
  )
    last.remove();
  const item = node(
    "div",
    { class: "toast" + (error ? " error" : "") },
    message,
  );
  container.append(item);
  setTimeout(() => item.remove(), 7000);
}
export const short = (id) =>
  id === "main"
    ? "Main conversation"
    : id.startsWith("tui:")
      ? "Terminal · " + id.slice(4).slice(-8)
      : "Chat · " + id.slice(0, 10);
/**
 * Assign pairwise-distinct sidebar labels for a list of session IDs (`W-P1-23`).
 * Colliding prefixes are widened (and suffixed with the tail) so two distinct
 * sessions never render identical text.
 */
export function sessionLabels(ids) {
  const uniqueIds = Array.from(new Set(ids));
  const labels = new Map();
  const baseFor = (id) => {
    if (id === "main") return "Main conversation";
    if (id.startsWith("tui:")) {
      const body = id.slice(4);
      return "Terminal · " + (body.length > 10 ? body.slice(-10) : body);
    }
    return "Chat · " + (id.length > 10 ? id.slice(0, 10) : id);
  };
  const counts = new Map();
  for (const id of uniqueIds) {
    const label = baseFor(id);
    counts.set(label, (counts.get(label) || 0) + 1);
  }
  const used = new Set();
  for (const id of uniqueIds) {
    let label = baseFor(id);
    if (counts.get(label) > 1 && id !== "main") {
      const body = id.startsWith("tui:") ? id.slice(4) : id;
      const prefix = id.startsWith("tui:") ? "Terminal · " : "Chat · ";
      let len = 10;
      label = `${prefix}${body.slice(0, 4)}…${body.slice(-4)}`;
      while (used.has(label) && len < body.length) {
        len += 2;
        label = `${prefix}${body.slice(0, Math.min(len, body.length))}`;
      }
      if (used.has(label)) label = `${prefix}${body}`;
    }
    used.add(label);
    labels.set(id, label);
  }
  return labels;
}
export const time = (seconds) => {
  const value = Number(seconds);
  if (!Number.isFinite(value)) return "—";
  if (value < 60) return value + "s";
  if (value < 3600) return Math.floor(value / 60) + "m " + (value % 60) + "s";
  return (
    Math.floor(value / 3600) + "h " + Math.floor((value % 3600) / 60) + "m"
  );
};
export const bytes = (value) =>
  value < 1024
    ? value + " B"
    : value < 1048576
      ? (value / 1024).toFixed(1) + " KiB"
      : (value / 1048576).toFixed(1) + " MiB";
export function identifier() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
}
export function safeLink(text) {
  try {
    const url = new URL(text);
    if (["https:", "http:"].includes(url.protocol)) return url.href;
  } catch {}
  return null;
}
