import { identifier } from "./dom.js";

/** Bounded exponential backoff with jitter for transient gateway drops. */
export function reconnectDelay(attempt, random = Math.random) {
  const index = Math.max(0, Math.floor(Number(attempt) || 0));
  const base = Math.min(15000, 800 * 2 ** index);
  return base + Math.floor(Math.min(1, Math.max(0, random())) * 400);
}

/** Idle deadlines for slow control methods (live model discovery can take
 *  tens of seconds on slow links; Git installs are bounded at 180 s server-side). */
export const METHOD_IDLE_MS = {
  "providers.autoconfigure": 60000,
  "providers.models": 60000,
  "quota.probe": 30000,
  "plugins.install_git": 200000,
  "plugins.update_git": 200000,
};

export function methodIdleMs(method, agentIdleMs) {
  if (method === "agent.send") return agentIdleMs;
  return METHOD_IDLE_MS[method] || 15000;
}

export class Gateway extends EventTarget {
  constructor() {
    super();
    this.socket = null;
    this.pending = new Map();
    this.ready = false;
    this.credentials = {};
    // Per-message idle timeout for agent.send, derived from server settings.
    this.agentIdleMs = 330000;
  }
  async loadAgentTimeout() {
    try {
      const settings = await this.request("agent.settings", {});
      const secs = Number(settings?.agent?.response_timeout_secs);
      if (Number.isFinite(secs) && secs >= 10 && secs <= 3600)
        this.agentIdleMs = (secs + 30) * 1000;
    } catch {
      // Keep the conservative default if settings cannot be read.
    }
  }
  reject(socket, reason) {
    for (const [id, call] of this.pending) {
      if (call.socket !== socket) continue;
      this.pending.delete(id);
      clearTimeout(call.timer);
      call.reject(Error(reason));
    }
  }
  disconnect() {
    const previous = this.socket;
    const wasConnected = this.ready || previous !== null;
    this.socket = null;
    this.ready = false;
    if (previous) {
      this.reject(previous, "Gateway connection closed");
      previous.close();
    }
    if (wasConnected) this.dispatchEvent(new Event("disconnected"));
  }
  async connect(credentials = {}) {
    this.disconnect();
    this.credentials = credentials;
    const socket = new WebSocket(
      (location.protocol === "https:" ? "wss:" : "ws:") +
        "//" +
        location.host +
        "/ws",
    );
    this.socket = socket;
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        socket.close();
        reject(Error("Gateway connection timed out"));
      }, 10000);
      socket.onopen = () => {
        clearTimeout(timer);
        resolve();
      };
      socket.onerror = () => {
        clearTimeout(timer);
        reject(Error("Gateway could not be reached"));
      };
      socket.onclose = () => {
        clearTimeout(timer);
        reject(Error("Gateway closed during connection"));
      };
    });
    if (this.socket !== socket) throw Error("Connection replaced");
    socket.onmessage = (event) => this.receive(socket, event);
    socket.onclose = () => {
      this.reject(socket, "Gateway disconnected before completion");
      if (this.socket !== socket) return;
      this.ready = false;
      this.dispatchEvent(new Event("disconnected"));
    };
    socket.onerror = () => {
      if (this.socket === socket)
        this.dispatchEvent(
          new CustomEvent("fault", { detail: "Gateway connection failed" }),
        );
    };
    try {
      await this.request("connect", credentials);
      if (this.socket !== socket) throw Error("Connection replaced");
      this.ready = true;
      await this.loadAgentTimeout();
      if (this.socket !== socket) throw Error("Connection replaced");
    } catch (error) {
      // A rejected connect handshake must not leave a half-open socket behind.
      if (this.socket === socket) this.disconnect();
      throw error;
    }
  }
  receive(socket, event) {
    if (socket !== this.socket) return;
    try {
      const response = JSON.parse(event.data);
      // Broadcast frames have type:"event" and no request id; ignore them here.
      if (response.type === "event") return;
      const call = this.pending.get(response.id);
      if (!call || call.socket !== socket) return;
      if (response.method) {
        // Idle-reset the agent.send timer on any streaming delta/tool event.
        if (call.idleMs) this.armIdle(call);
        call.onEvent?.(response);
        return;
      }
      this.pending.delete(response.id);
      clearTimeout(call.timer);
      if (response.error || response.ok !== true)
        call.reject(
          Error(response.error?.message || "Gateway rejected the request"),
        );
      else call.resolve(response.result);
    } catch (error) {
      this.dispatchEvent(new CustomEvent("fault", { detail: error.message }));
      socket.close();
    }
  }
  armIdle(call) {
    clearTimeout(call.timer);
    call.timer = setTimeout(() => {
      this.pending.delete(call.id);
      call.reject(Error("Gateway request timed out"));
      if (call.method === "agent.send" && call.socket === this.socket) {
        // Cooperative abort first; close only as last resort.
        try {
          call.socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: identifier(),
              method: "agent.abort",
              params: { session_id: call.sessionId },
            }),
          );
        } catch {}
        setTimeout(() => {
          if (call.socket === this.socket) call.socket.close();
        }, 1500);
      }
    }, call.idleMs);
  }
  request(method, params = {}, onEvent = null) {
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN)
      return Promise.reject(Error("Gateway is disconnected"));
    const id = identifier();
    const idleMs = methodIdleMs(method, this.agentIdleMs);
    return new Promise((resolve, reject) => {
      const call = {
        id,
        socket,
        resolve,
        reject,
        timer: null,
        onEvent,
        method,
        idleMs,
        sessionId: params?.session_id || "main",
      };
      this.pending.set(id, call);
      this.armIdle(call);
      try {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
      } catch (error) {
        clearTimeout(call.timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }
  async sendAbort(sessionId) {
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN) return false;
    try {
      const abortPromise = this.request("agent.abort", {
        session_id: sessionId || "main",
      });
      const timeout = new Promise((_, reject) =>
        setTimeout(() => reject(Error("Abort timed out")), 1500),
      );
      const result = await Promise.race([abortPromise, timeout]);
      return Boolean(result?.aborted);
    } catch {
      return false;
    }
  }
}
