import { $, node, toast, bytes } from "../core/dom.js";
import { state, log } from "../core/state.js";
import { addPreparedImage } from "./chat.js";
let gateway,
  currentPath = "",
  selected = null;
export async function loadFiles(path = currentPath) {
  if (!gateway.ready) return;
  const result = await gateway.request("files.list", { path });
  currentPath = result.path;
  $("files-path").textContent = result.path || "WORKSPACE";
  $("files-up").disabled = !currentPath;
  $("files-list").replaceChildren(
    ...result.entries.map((entry) =>
      node(
        "button",
        {
          class: "file-row",
          onclick: () => {
            if (entry.directory)
              loadFiles(entry.path).catch((error) =>
                toast(error.message, true),
              );
            else
              preview(entry.path).catch((error) => toast(error.message, true));
          },
        },
        node("span", {}, entry.directory ? "▸" : "·"),
        node("span", {}, entry.name),
        node("small", {}, entry.directory ? "DIR" : bytes(entry.bytes)),
      ),
    ),
  );
  if (!result.entries.length)
    $("files-list").append(
      node("p", { class: "empty-note" }, "This directory is empty."),
    );
}
async function preview(path) {
  selected = null;
  $("file-attach").hidden = true;
  selected = await gateway.request("files.read", { path });
  $("file-preview").replaceChildren();
  $("file-attach").hidden = selected.kind !== "image";
  if (selected.kind === "image") {
    $("file-preview").append(
      node("img", {
        src: "data:" + selected.media_type + ";base64," + selected.base64,
        alt: selected.name,
      }),
      node(
        "div",
        { class: "file-metadata" },
        selected.name +
          " · " +
          selected.width +
          " × " +
          selected.height +
          " · " +
          bytes(selected.bytes),
      ),
    );
  } else
    $("file-preview").append(
      node("pre", {}, selected.text),
      node(
        "div",
        { class: "file-metadata" },
        selected.name + " · " + bytes(selected.bytes),
      ),
    );
  log("Previewed workspace file: " + selected.name);
}
export function initFiles(rpc) {
  gateway = rpc;
  $("files-up").onclick = () => {
    const parts = currentPath.split("/").filter(Boolean);
    parts.pop();
    loadFiles(parts.join("/")).catch((error) => toast(error.message, true));
  };
  $("file-attach").onclick = () => {
    if (state.busy || !selected || selected.kind !== "image") return;
    try {
      addPreparedImage({
        name: selected.name,
        media_type: selected.media_type,
        base64: selected.base64,
      });
      toast("Actual image attached to your next message");
    } catch (error) {
      toast(error.message, true);
    }
  };
}
