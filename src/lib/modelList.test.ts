// [INPUT]: 调用 modelList 的纯函数。
// [OUTPUT]: 验证输入边界和返回顺序。
// [POS]: Node 回归测试。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
// Run: node src/lib/modelList.test.ts (Node 22.6+ runs TypeScript directly).
import { test } from "node:test";
import assert from "node:assert/strict";
import type { Provider } from "./api.ts";
import { withFetchedModels } from "./modelList.ts";

const magpie: Provider = {
  id: "magpie", name: "Magpie", protocol: "openai", baseUrl: "http://127.0.0.1:3425/v1",
  model: "", needsKey: false,
};

const fetched = ["openai/gpt-5", "anthropic/claude-sonnet", "openai/gpt-5"];

test("a fetched list becomes the provider's saved models, with the current model kept and duplicates dropped", () => {
  const next = withFetchedModels(magpie, fetched);
  assert.deepEqual(next.models, ["openai/gpt-5", "anthropic/claude-sonnet"]);
  assert.equal(next.model, "openai/gpt-5");
});

test("a model the listener already typed stays selected and stays in the list", () => {
  const next = withFetchedModels({ ...magpie, model: "local/my-model" }, fetched);
  assert.equal(next.model, "local/my-model");
  assert.equal(next.models?.[0], "local/my-model");
  assert.ok(next.models?.includes("openai/gpt-5"));
});

test("models picked earlier and missing from the new list are kept", () => {
  const next = withFetchedModels({ ...magpie, models: ["kept/one"] }, ["fresh/two"]);
  assert.deepEqual(next.models, ["kept/one", "fresh/two"]);
});

test("an empty reply leaves the provider untouched", () => {
  const typed = { ...magpie, model: "hand/typed", models: ["hand/typed"] };
  assert.equal(withFetchedModels(typed, []), typed);
  assert.equal(withFetchedModels(typed, ["  ", ""]), typed);
});
