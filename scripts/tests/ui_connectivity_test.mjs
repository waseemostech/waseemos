import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const assets = new URL("../../crates/waseemos-web/assets/", import.meta.url);
const loadModule = async (path) => {
  const url = new URL(path, assets);
  const source = (await readFile(url, "utf8")).replace(
    /from "(\.\.?\/[^"]+)"/g,
    (_, relative) => `from "${new URL(relative, url).href}"`,
  );
  return import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);
};

const { reconnectDelay, Gateway } = await loadModule("core/rpc.js");
const { validateAgentValues } = await loadModule("features/agent.js");

class FakeSocket {
  static OPEN = 1;
  constructor() {
    this.readyState = 0;
    this.closed = false;
    this.sent = [];
    this.onopen = null;
    this.onclose = null;
    this.onerror = null;
    this.onmessage = null;
  }
  open() {
    this.readyState = FakeSocket.OPEN;
    this.onopen?.();
  }
  send(text) {
    this.sent.push(JSON.parse(text));
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    this.readyState = 3;
    this.onclose?.();
  }
  respond(id, result) {
    this.onmessage?.({ data: JSON.stringify({ id, ok: true, result }) });
  }
}

test("reconnect backoff is bounded and monotonic", () => {
  const first = reconnectDelay(0, () => 0);
  const second = reconnectDelay(1, () => 0);
  const cap = reconnectDelay(60, () => 0.999);
  assert.ok(second > first);
  assert.ok(cap <= 15400);
  assert.ok(reconnectDelay(0, () => 1) <= first + 400);
});

test("disconnect is idempotent and emits one disconnected event", () => {
  const gateway = new Gateway();
  let events = 0;
  gateway.addEventListener("disconnected", () => events++);
  gateway.disconnect();
  gateway.disconnect();
  assert.equal(events, 0);
  gateway.socket = new FakeSocket();
  gateway.ready = true;
  gateway.disconnect();
  gateway.disconnect();
  assert.equal(events, 1);
});

test("failed connect handshake closes the socket", async () => {
  const originalWebSocket = globalThis.WebSocket;
  const originalLocation = globalThis.location;
  const sockets = [];
  globalThis.WebSocket = class extends FakeSocket {
    constructor() {
      super();
      sockets.push(this);
      queueMicrotask(() => this.open());
    }
  };
  globalThis.location = { protocol: "http:", host: "127.0.0.1:8765" };
  try {
    const gateway = new Gateway();
    const connecting = gateway.connect({ token: "bad" });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const socket = sockets[0];
    assert.ok(socket, "WebSocket should have been created");
    const connectFrame = socket.sent.find((frame) => frame.method === "connect");
    assert.ok(connectFrame, "connect frame should be sent");
    // Simulate an explicit RPC rejection response (connect handler checks ok !== true).
    socket.onmessage?.({
      data: JSON.stringify({
        id: connectFrame.id,
        ok: false,
        error: { message: "token_mismatch" },
      }),
    });
    await assert.rejects(connecting, /token_mismatch/);
    assert.equal(socket.closed, true, "handshake failure must close the socket");
    assert.equal(gateway.socket, null);
    assert.equal(gateway.ready, false);
  } finally {
    globalThis.WebSocket = originalWebSocket;
    globalThis.location = originalLocation;
  }
});

test("agent settings validation rejects NaN and out-of-range numbers", () => {
  const valid = {
    "agent-access": "full",
    "agent-thinking": "default",
    "agent-max_rounds": "64",
    "agent-context_tokens": "32768",
    "agent-max_tokens": "8192",
    "agent-response_timeout_secs": "300",
  };
  const read = (id) => valid[id];
  const parsed = validateAgentValues(read);
  assert.equal(parsed.max_rounds, 64);
  assert.equal(parsed.thinking, null);
  assert.equal(parsed.access, "full");
  assert.throws(() => validateAgentValues((id) => (id === "agent-max_rounds" ? "0" : read(id))), /max rounds/);
  assert.throws(() => validateAgentValues((id) => (id === "agent-context_tokens" ? "" : read(id))), /context tokens/);
  assert.throws(() => validateAgentValues((id) => (id === "agent-response_timeout_secs" ? "5000" : read(id))), /response timeout secs/);
});
