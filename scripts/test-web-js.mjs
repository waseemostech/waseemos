// Pure unit tests for embedded Web UI JavaScript helpers (`W-P1-23`).
import test from "node:test";
import assert from "node:assert/strict";

// Provide minimal browser globals so core/dom.js loads cleanly in Node.
globalThis.document = {
  getElementById: () => null,
  createElement: () => ({}),
  createTextNode: () => ({}),
};
globalThis.Node = class {};

const { sessionLabels } = await import("../crates/waseemos-web/assets/core/dom.js");

test("sessionLabels produces pairwise-distinct labels for colliding prefixes", () => {
  const ids = [
    "main",
    "a04fac6805-1111",
    "a04fac6805-2222",
    "tui:123-456",
    "tui:123-789",
  ];
  const labels = sessionLabels(ids);
  assert.equal(labels.get("main"), "Main conversation");
  assert.equal(new Set(labels.values()).size, ids.length);

  // 50 colliding-prefix IDs must all stay unique.
  const many = Array.from({ length: 50 }, (_, i) => `collide0000000-${String(i).padStart(3, "0")}`);
  const manyLabels = sessionLabels(many);
  assert.equal(new Set(manyLabels.values()).size, many.length);
});
