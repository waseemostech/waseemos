import { $, toast } from "../core/dom.js";
import { log } from "../core/state.js";
import { initAgent, loadAgent } from "./agent.js";
let gateway;
export async function loadConfig() {
  await loadAgent();
  if (gateway.ready)
    $("config-view").textContent = JSON.stringify(
      await gateway.request("config.get"),
      null,
      2,
    );
}
export function initSettings(rpc) {
  gateway = rpc;
  initAgent(rpc);
  $("refresh-config").onclick = () =>
    loadConfig().catch((error) => toast(error.message, true));
  $("connection-settings").onclick = () => $("auth-dialog").showModal();
  $("stop-gateway").onclick = async () => {
    if (
      !confirm(
        "Stop the actual gateway? Start it again from the WaseemOS terminal.",
      )
    )
      return;
    try {
      await gateway.request("gateway.stop");
      log("Gateway accepted shutdown");
      toast("Gateway shutdown requested. F8 in the terminal starts it again.");
    } catch (error) {
      toast(error.message, true);
    }
  };
  $("disable-web").onclick = async () => {
    if (
      !confirm(
        "Disable this browser interface? F9 in the terminal enables it again.",
      )
    )
      return;
    try {
      await gateway.request("webui.set", { enabled: false });
      log("Web UI disabled in the persisted configuration");
      toast("Web UI disabled. Use F9 in the terminal to enable it.");
    } catch (error) {
      toast(error.message, true);
    }
  };
}
