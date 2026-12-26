import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(
  new URL("../../crates/waseemos-web/assets/core/dom.js", import.meta.url),
  "utf8",
);
const moduleUrl = `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const { sessionLabels } = await import(moduleUrl);

test("session labels are unique and stable for colliding prefixes", () => {
  const ids = [
    "main",
    ...Array.from({ length: 50 }, (_, index) =>
      `collision-prefix-${index.toString().padStart(4, "0")}`,
    ),
    "tui:123-1000000000001",
    "tui:123-1000000000002",
  ];
  const labels = sessionLabels(ids);
  const values = ids.map((id) => labels.get(id));
  assert.equal(new Set(values).size, ids.length);
  assert.equal(labels.get("main"), "Main conversation");
  assert.deepEqual([...sessionLabels(ids)], [...labels]);
});

