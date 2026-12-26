import { node, safeLink, toast } from "../core/dom.js";
// Build elements from text. Model output never becomes trusted HTML.
export function renderText(target, text) {
  const parts = text.split(String.fromCharCode(96).repeat(3));
  const content = [];
  parts.forEach((part, index) => {
    if (index % 2) {
      const newline = part.indexOf("\n");
      const language =
        newline < 0 ? "code" : part.slice(0, newline).trim().slice(0, 40);
      const code = newline < 0 ? part : part.slice(newline + 1);
      const copy = node(
        "button",
        {
          class: "text-button",
          type: "button",
          onclick: async () => {
            try {
              await navigator.clipboard.writeText(code);
              toast("Code copied");
            } catch {
              toast(
                "Clipboard access is unavailable in this browser context",
                true,
              );
            }
          },
        },
        "Copy",
      );
      content.push(
        node(
          "div",
          { class: "code-block" },
          node("div", { class: "code-label" }, language || "code", copy),
          node("pre", {}, node("code", {}, code)),
        ),
      );
    } else {
      for (const paragraph of part.split(/\n\s*\n/)) {
        if (!paragraph) continue;
        const p = node("p", {});
        const expression = /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g;
        let last = 0;
        for (const match of paragraph.matchAll(expression)) {
          p.append(paragraph.slice(last, match.index));
          const href = safeLink(match[2]);
          p.append(
            href
              ? node(
                  "a",
                  { href, target: "_blank", rel: "noopener noreferrer" },
                  match[1],
                )
              : match[0],
          );
          last = match.index + match[0].length;
        }
        p.append(paragraph.slice(last));
        p.style.whiteSpace = "pre-wrap";
        content.push(p);
      }
    }
  });
  target.replaceChildren(...content);
}
