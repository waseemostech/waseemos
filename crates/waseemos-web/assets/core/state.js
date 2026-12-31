export const state = {
  view: "chat",
  busy: false,
  loading: false,
  session: "main",
  model: "",
  sessions: [],
  activity: [],
  status: null,
  latency: [],
  images: [],
};
export function log(text) {
  state.activity.unshift({
    time: new Date().toLocaleTimeString("en-GB"),
    text,
  });
  state.activity = state.activity.slice(0, 500);
  window.dispatchEvent(new Event("activity-updated"));
}
export function navigate(view) {
  if (!document.querySelector('[data-page="' + view + '"]')) return;
  state.view = view;
  document.body.dataset.view = view;
  for (const page of document.querySelectorAll("[data-page]"))
    page.classList.toggle("active", page.dataset.page === view);
  for (const item of document.querySelectorAll("#navigation [data-view]"))
    item.classList.toggle("active", item.dataset.view === view);
  const label = {
    chat: "WaseemOS",
    overview: "Overview",
    providers: "AI providers",
    quota: "Free quota",
    plugins: "Plugins",
    adapters: "Adapters & connections",
    automation: "Automation",
    files: "Workspace files",
    activity: "Activity",
    settings: "Settings",
  }[view];
  document.getElementById("page-label").textContent = label;
  document.title = view === "chat" ? "WaseemOS — Your AI workspace" : `${label} · WaseemOS`;
  for (const button of document.querySelectorAll("#navigation [data-view]")) {
    if (button.dataset.view === view)
      button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  history.replaceState(null, "", "#" + view);
  window.dispatchEvent(new CustomEvent("view-changed", { detail: view }));
}
export function busy(value) {
  state.busy = value;
  window.dispatchEvent(new Event("busy-changed"));
}
