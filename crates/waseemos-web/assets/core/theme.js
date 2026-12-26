// Apply a saved theme before the stylesheet paints; no provider credentials are stored here.
(() => {
  "use strict";
  const key = "waseemos.theme";
  const system = matchMedia("(prefers-color-scheme: dark)");
  function readPreference() {
    try {
      const value = localStorage.getItem(key);
      return value === "dark" || value === "light" ? value : null;
    } catch {
      return null;
    }
  }
  let preference = readPreference();
  function apply() {
    const theme = preference || (system.matches ? "dark" : "light");
    document.documentElement.dataset.theme = theme;
    const color = theme === "dark" ? "#212121" : "#ffffff";
    document
      .querySelector('meta[name="theme-color"]')
      ?.setAttribute("content", color);
    const toggle = document.getElementById("theme-toggle");
    if (toggle) {
      const label =
        theme === "dark" ? "Switch to light theme" : "Switch to dark theme";
      toggle.setAttribute("aria-label", label);
      toggle.title = label;
      toggle.setAttribute("aria-pressed", String(theme === "dark"));
    }
  }
  apply();
  document.addEventListener(
    "DOMContentLoaded",
    () => {
      document.getElementById("theme-toggle").addEventListener("click", () => {
        preference =
          document.documentElement.dataset.theme === "dark" ? "light" : "dark";
        try {
          localStorage.setItem(key, preference);
        } catch {
          /* Session switching still works when storage is blocked. */
        }
        apply();
      });
      apply();
    },
    { once: true },
  );
  system.addEventListener("change", () => {
    if (!preference) apply();
  });
  window.addEventListener("storage", (event) => {
    if (event.key === key || event.key === null) {
      preference = readPreference();
      apply();
    }
  });
})();
