import { $, toast } from "../core/dom.js";
const fields = [
  "access",
  "thinking",
  "max_rounds",
  "context_tokens",
  "max_tokens",
  "response_timeout_secs",
];
const numericBounds = {
  max_rounds: [1, 256],
  context_tokens: [4096, 2000000],
  max_tokens: [1, Number.MAX_SAFE_INTEGER],
  response_timeout_secs: [10, 3600],
};
export function validateAgentValues(read) {
  const agent = {};
  for (const field of fields) {
    const value = read("agent-" + field);
    if (numericBounds[field]) {
      const number = Number(value);
      const [min, max] = numericBounds[field];
      if (!Number.isSafeInteger(number) || number < min || number > max) {
        throw Error(
          `${field.replaceAll("_", " ")} must be an integer between ${min} and ${max}`,
        );
      }
      agent[field] = number;
    } else if (field === "access") {
      agent[field] = value;
    } else if (field === "thinking") {
      agent[field] = value === "default" ? null : value;
    }
  }
  return agent;
}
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
      const agent = validateAgentValues((id) => $(id).value);
      agent.coding_mode = $("agent-coding_mode").checked;
      await gateway.request("agent.configure", {
        agent,
        browser_enabled: $("agent-browser_enabled").checked,
      });
      dirty = false;
      await gateway.loadAgentTimeout();
      await loadAgent();
      toast("Agent settings saved. Applies to the next request.");
    } catch (error) {
      toast(error.message, true);
    } finally {
      button.disabled = false;
    }
  };
}
