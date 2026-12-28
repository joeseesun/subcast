// [INPUT]: 调用 favoriteEpisodes 的纯函数。
// [OUTPUT]: 验证输入边界和返回顺序。
// [POS]: Node 回归测试。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
// Run: node src/lib/favoriteEpisodes.test.ts
import { test } from "node:test";
import assert from "node:assert/strict";
import { createFavoriteLookup } from "./favoriteEpisodes.ts";
import type { Episode } from "./api.ts";

const episode = (id: string): Episode => ({
  id, showId: "show", guid: id, title: `Episode ${id}`, progress: 0, hasTranscript: false,
});

function lookup(fetchEpisode: (id: string) => Promise<Episode | null>) {
  const cache = new Map<string, Episode>();
  return createFavoriteLookup(fetchEpisode, cache, (rows) => rows.forEach((row) => cache.set(row.id, row)));
}

test("favorite resolution preserves order and one row per saved reference", async () => {
  const result = await lookup(async (id) => id === "ready" ? episode(id) : null).resolve([
    { id: "missing", at: 1 },
    { id: "ready", at: 2 },
    { id: "missing", at: 3 },
  ]);
  assert.equal(result.length, 3);
  assert.deepEqual(result.map((item) => item.status), ["missing", "ready", "missing"]);
  assert.equal(result[1].status === "ready" ? result[1].episode.title : "", "Episode ready");
});

test("temporary failures are distinct and duplicate references fetch once", async () => {
  let calls = 0;
  const result = await lookup(async () => { calls++; throw new Error("temporary"); }).resolve([
    { id: "error", at: 1 },
    { id: "error", at: 2 },
  ]);
  assert.equal(calls, 1);
  assert.deepEqual(result.map((item) => item.status), ["error", "error"]);
});

test("a missing row can be retried concurrently and reordered without duplicate fetches", async () => {
  let calls = 0;
  let available = false;
  const { resolve } = lookup(async (id) => {
    calls++;
    return available || id === "b" ? episode(id) : null;
  });
  const a = { id: "a", at: 1 }, b = { id: "b", at: 2 };
  assert.deepEqual((await resolve([a, b])).map((item) => item.status), ["missing", "ready"]);
  available = true;
  const [retry, reordered] = await Promise.all([resolve([a]), resolve([b, a])]);
  assert.equal(retry[0].status, "ready");
  assert.deepEqual(reordered.map((item) => item.favorite.id), ["b", "a"]);
  assert.ok(reordered.every((item) => item.status === "ready"));
  assert.equal(calls, 3);
});

test("sync supersedes an in-flight lookup without letting stale data back into cache", async () => {
  let release!: (ep: Episode) => void;
  const old = new Promise<Episode>((resolve) => { release = resolve; });
  let calls = 0;
  const { resolve, invalidate } = lookup(async (id) => ++calls === 1 ? old : episode(id));
  const saved = [{ id: "a", at: 1 }];
  const first = resolve(saved);
  invalidate();
  const fresh = await resolve(saved);
  release({ ...episode("a"), title: "stale" });
  assert.deepEqual(await first, fresh);
  assert.deepEqual(await resolve(saved), fresh);
  assert.equal(calls, 2);
});
