// One real conversation sidebar, with keyboard-accessible mobile navigation.
export function initShell() {
  const media = matchMedia("(max-width: 760px)");
  const sidebar = document.getElementById("sidebar");
  const workspace = document.querySelector(".workspace");
  const toggle = document.getElementById("sidebar-toggle");
  const backdrop = document.getElementById("sidebar-backdrop");
  let open = !media.matches;
  let previousFocus = null;
  const focusable = () =>
    Array.from(
      sidebar.querySelectorAll(
        "button:not(:disabled),a[href],select:not(:disabled)",
      ),
    ).filter((element) => !element.hidden && element.getClientRects().length);
  function apply(focus = false) {
    document.body.classList.toggle("sidebar-open", media.matches && open);
    document.body.classList.toggle(
      "sidebar-collapsed",
      !media.matches && !open,
    );
    sidebar.inert = !open;
    workspace.inert = media.matches && open;
    toggle.setAttribute("aria-expanded", String(open));
    toggle.setAttribute("aria-label", open ? "Close sidebar" : "Open sidebar");
    backdrop.hidden = !media.matches || !open;
    if (media.matches) {
      sidebar.setAttribute("role", "dialog");
      sidebar.setAttribute("aria-modal", String(open));
    } else {
      sidebar.removeAttribute("role");
      sidebar.removeAttribute("aria-modal");
    }
    if (focus && media.matches && open)
      requestAnimationFrame(() => {
        if (media.matches && open)
          focusable()[0]?.focus({ preventScroll: true });
      });
    if (focus && !open) (previousFocus || toggle).focus();
  }
  function close() {
    open = false;
    apply(true);
  }
  toggle.onclick = () => {
    previousFocus = document.activeElement;
    open = !open;
    apply(true);
  };
  document.getElementById("sidebar-close").onclick = close;
  backdrop.onclick = close;
  media.addEventListener("change", () => {
    open = !media.matches;
    apply();
  });
  window.addEventListener("view-changed", () => {
    if (media.matches && open) close();
  });
  document.addEventListener("keydown", (event) => {
    if (!media.matches || !open) return;
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
    if (event.key !== "Tab") return;
    const elements = focusable();
    const first = elements[0],
      last = elements.at(-1);
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last?.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first?.focus();
    }
  });
  apply();
}
