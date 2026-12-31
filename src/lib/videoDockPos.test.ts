import assert from "node:assert/strict";
import test from "node:test";
import { clampFloatPos, defaultFloatPos, DEFAULT_FLOAT_SIZE, FLOAT_MARGIN, MINIMIZED_FLOAT_SIZE } from "./videoDockPos.ts";

test("defaultFloatPos anchors near bottom-right within viewport", () => {
  const pos = defaultFloatPos(1440, 900);
  assert.deepEqual(pos, {
    x: 1440 - DEFAULT_FLOAT_SIZE.w - 24,
    y: 900 - DEFAULT_FLOAT_SIZE.h - 96,
  });
});

test("clampFloatPos keeps dragged window strictly inside viewport bounds", () => {
  assert.deepEqual(clampFloatPos({ x: -100, y: -50 }, 1280, 720), { x: FLOAT_MARGIN, y: FLOAT_MARGIN });
  assert.deepEqual(clampFloatPos({ x: 5000, y: 3000 }, 1280, 720), {
    x: 1280 - DEFAULT_FLOAT_SIZE.w - FLOAT_MARGIN,
    y: 720 - DEFAULT_FLOAT_SIZE.h - FLOAT_MARGIN,
  });
});

test("clampFloatPos adapts to minimized bar size and tiny viewports", () => {
  const minPos = clampFloatPos({ x: 2000, y: 2000 }, 1000, 600, MINIMIZED_FLOAT_SIZE.w, MINIMIZED_FLOAT_SIZE.h);
  assert.deepEqual(minPos, {
    x: 1000 - MINIMIZED_FLOAT_SIZE.w - FLOAT_MARGIN,
    y: 600 - MINIMIZED_FLOAT_SIZE.h - FLOAT_MARGIN,
  });
  const tiny = clampFloatPos({ x: 50, y: 50 }, 200, 100);
  assert.deepEqual(tiny, { x: FLOAT_MARGIN, y: FLOAT_MARGIN });
});
