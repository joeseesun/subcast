// [INPUT]: 调用 syncRevision 的纯函数。
// [OUTPUT]: 验证输入边界和返回顺序。
// [POS]: Node 回归测试。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
// Run: node src/lib/syncRevision.test.ts
import { test } from "node:test";
import assert from "node:assert/strict";
import { syncViewChanges } from "./syncRevision.ts";

const report = (patch: Partial<Parameters<typeof syncViewChanges>[0]> = {}) => ({
  blobsChanged: false,
  showsChanged: false,
  results: [{ updatedEpisodes: 0 }],
  ...patch,
});

test("updated episode metadata refreshes mounted views even when shows are unchanged", () => {
  assert.deepEqual(syncViewChanges(report({ results: [{ updatedEpisodes: 1 }] })), { episodes: true, refresh: true });
});

test("unchanged sync does not bump the view revision", () => {
  assert.deepEqual(syncViewChanges(report()), { episodes: false, refresh: false });
  assert.deepEqual(syncViewChanges(report({ blobsChanged: true })), { episodes: false, refresh: true });
  assert.deepEqual(syncViewChanges(report({ showsChanged: true })), { episodes: true, refresh: true });
});
