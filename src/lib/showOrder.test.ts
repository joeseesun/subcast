// [INPUT]: 调用 showOrder 的纯函数。
// [OUTPUT]: 验证输入边界和返回顺序。
// [POS]: Node 回归测试。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
// Run: node src/lib/showOrder.test.ts (Node 22.6+ runs TypeScript directly).
import { test } from "node:test";
import assert from "node:assert/strict";
import { addGroup, assignGroup, deleteGroup, groupShows, renameGroup, showGroupOf, sortShowsByName } from "./showOrder.ts";

const show = (id: string, title: string) => ({ id, title });

test("a custom name sorts in place of the original title", () => {
  const shows = [show("b", "Beta Podcast"), show("z", "Zeta Podcast")];
  const sorted = sortShowsByName(shows, { z: "Alpha Notes" });
  assert.deepEqual(sorted.map((s) => s.id), ["z", "b"]);
  assert.deepEqual(shows.map((s) => s.id), ["b", "z"]);
});

test("a blank custom name falls back to the original title", () => {
  const shows = [show("a", "Zeta"), show("b", "Alpha")];
  assert.deepEqual(sortShowsByName(shows, { a: "   " }).map((s) => s.id), ["b", "a"]);
});

test("names sort case-insensitively, like the library's NOCASE order", () => {
  const shows = [show("b", "beta"), show("a", "Alpha"), show("c", "alpha 2")];
  assert.deepEqual(sortShowsByName(shows).map((s) => s.id), ["a", "c", "b"]);
});

test("a show with no group, or a group that was deleted, stays ungrouped", () => {
  assert.equal(showGroupOf("a", { a: "AI" }, ["AI"]), "AI");
  assert.equal(showGroupOf("a", { a: "   " }, ["AI"]), undefined);
  assert.equal(showGroupOf("a", { a: "Gone" }, ["AI"]), undefined);
  assert.equal(showGroupOf("b", { a: "AI" }, ["AI"]), undefined);
});

test("groups keep their own order, and ungrouped shows come first", () => {
  const shows = [show("c", "C"), show("a", "A"), show("b", "B"), show("d", "D")];
  const groups = groupShows(shows, { a: "技术", b: "技术", c: "新闻" }, ["新闻", "技术"]);
  assert.deepEqual(groups.map((g) => [g.name, g.shows.map((s) => s.id)]), [
    [undefined, ["d"]],
    ["新闻", ["c"]],
    ["技术", ["a", "b"]],
  ]);
});

test("an empty group is still listed, and shows inside a group sort by their display name", () => {
  const shows = [show("z", "Zeta"), show("b", "Beta")];
  const groups = groupShows(shows, { z: "技术", b: "技术" }, ["空的", "技术"], { z: "Alpha Notes" });
  assert.deepEqual(groups.map((g) => g.name), [undefined, "空的", "技术"]);
  assert.deepEqual(groups[2].shows.map((s) => s.id), ["z", "b"]);
});

test("a group can be added, renamed in place, and deleted without removing its shows", () => {
  assert.deepEqual(addGroup(["新闻"], " 技术 "), ["新闻", "技术"]);
  assert.equal(addGroup(["新闻"], "新闻"), undefined);
  assert.equal(addGroup(["新闻"], "   "), undefined);

  assert.deepEqual(renameGroup(["新闻", "技术"], { a: "新闻" }, "新闻", "时事"), { groups: ["时事", "技术"], showGroups: { a: "时事" } });
  assert.equal(renameGroup(["新闻", "技术"], {}, "新闻", "技术"), undefined);
  assert.equal(renameGroup(["新闻"], {}, "新闻", "  "), undefined);

  assert.deepEqual(deleteGroup(["新闻", "技术"], { a: "新闻", b: "技术" }, "新闻"), { groups: ["技术"], showGroups: { b: "技术" } });
});

test("moving a show into an unknown group leaves it ungrouped", () => {
  assert.deepEqual(assignGroup(["新闻"], { a: "新闻" }, "b", "新闻"), { a: "新闻", b: "新闻" });
  assert.deepEqual(assignGroup(["新闻"], { a: "新闻" }, "a", undefined), {});
  assert.deepEqual(assignGroup(["新闻"], { a: "新闻" }, "b", "没有这组"), { a: "新闻" });
});
