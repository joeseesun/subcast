// [INPUT]: 无外部运行依赖，读写 localStorage 持久化悬浮视频窗位置。
// [OUTPUT]: 导出 FloatPos、尺寸常量、默认/边界钳位函数及读写方法。
// [POS]: VideoDock 悬浮视频小窗的纯几何计算模块。
// [PROTOCOL]: Update this header on change, then check AGENTS.md

export interface FloatPos {
  x: number;
  y: number;
}

export const DEFAULT_FLOAT_SIZE = { w: 340, h: 191 };
export const MINIMIZED_FLOAT_SIZE = { w: 256, h: 44 };
export const FLOAT_MARGIN = 12;

const STORAGE_KEY = "subcast.videoFloatPos";

export function clampFloatPos(
  pos: FloatPos,
  vw: number,
  vh: number,
  w = DEFAULT_FLOAT_SIZE.w,
  h = DEFAULT_FLOAT_SIZE.h,
): FloatPos {
  const maxX = Math.max(FLOAT_MARGIN, vw - w - FLOAT_MARGIN);
  const maxY = Math.max(FLOAT_MARGIN, vh - h - FLOAT_MARGIN);
  return {
    x: Math.round(Math.max(FLOAT_MARGIN, Math.min(pos.x, maxX))),
    y: Math.round(Math.max(FLOAT_MARGIN, Math.min(pos.y, maxY))),
  };
}

export function defaultFloatPos(
  vw: number,
  vh: number,
  w = DEFAULT_FLOAT_SIZE.w,
  h = DEFAULT_FLOAT_SIZE.h,
): FloatPos {
  return clampFloatPos({ x: vw - w - 24, y: vh - h - 96 }, vw, vh, w, h);
}

export function readFloatPos(): FloatPos | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<FloatPos>;
    if (typeof parsed?.x === "number" && Number.isFinite(parsed.x) && typeof parsed?.y === "number" && Number.isFinite(parsed.y)) {
      return { x: parsed.x, y: parsed.y };
    }
    return null;
  } catch {
    return null;
  }
}

export function writeFloatPos(pos: FloatPos | null): void {
  try {
    if (!pos) localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, JSON.stringify({ x: Math.round(pos.x), y: Math.round(pos.y) }));
  } catch {
    /* ignore storage errors */
  }
}
