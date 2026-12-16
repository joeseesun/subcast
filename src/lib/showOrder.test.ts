// Run: node src/lib/showOrder.test.ts (Node 22.6+ runs TypeScript directly).
import { test } from "node:test";
import assert from "node:assert/strict";
import { sortShowsByName } from "./showOrder.ts";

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
