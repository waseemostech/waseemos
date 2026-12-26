import { $, toast } from "../core/dom.js";
const fields = [
  "access",
  "thinking",
  "max_rounds",
  "context_tokens",
  "max_tokens",
  "response_timeout_secs",
];
let gateway,
  dirty = false;
export async function loadAgent() {
  if (!gateway.ready || dirty) return;
  const value = await gateway.request("agent.settings");
  for (const field of fields)
    $("agent-" + field).value = value.agent[field] ?? "default";
  $("agent-coding_mode").checked = value.agent.coding_mode;
  $("agent-browser_enabled").checked = value.browser_enabled;
  $("agent-model").textContent = value.agent.model;
}
export function initAgent(rpc) {
  gateway = rpc;
  $("agent-form").oninput = () => {
    dirty = true;
  };
  $("agent-reload").onclick = () => {
    dirty = false;
    loadAgent().catch((error) => toast(error.message, true));
  };
  $("agent-form").onsubmit = async (event) => {
    event.preventDefault();
    const button = $("agent-save");
    button.disabled = true;
    try {
      const agent = {};
      for (const field of fields) {
        const value = $("agent-" + field).value;
        agent[field] =
          field === "access"
            ? value
            : field === "thinking"
              ? value === "default"
                ? null
                : value
              : Number(value);
      }
      agent.coding_mode = $("agent-coding_mode").checked;
      await gateway.request("agent.configure", {
        agent,
        browser_enabled: $("agent-browser_enabled").checked,
      });
      dirty = false;
      await loadAgent();
      toast("Agent settings saved. Applies to the next request.");
    } catch (error) {
      toast(error.message, true);
    } finally {
      button.disabled = false;
    }
  };
}
