// [INPUT]: 读取 useVideoDock 状态、YouTubePlayer、布局和持久化悬浮位置。
// [OUTPUT]: 渲染根部唯一的视频播放器，支持在详情页停靠、离页悬浮拖动、一键收起为紧凑播放条与剧场模式。
// [POS]: 挂载在 App 根部，保持 iframe 不因路由切换重载。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
import { useEffect, useRef, useState } from "react";
import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import { ExternalLink, GripHorizontal, Maximize2, Minimize2, Pause, Play, X } from "lucide-react";
import type { Episode } from "../lib/api";
import { YouTubePlayer } from "./Players";
import { Tooltip } from "./Tooltip";
import { useLayout } from "../lib/layout";
import { useStore } from "../store";
import { t } from "../lib/i18n";
import {
  clampFloatPos,
  defaultFloatPos,
  DEFAULT_FLOAT_SIZE,
  MINIMIZED_FLOAT_SIZE,
  readFloatPos,
  writeFloatPos,
  type FloatPos,
} from "../lib/videoDockPos";

interface Slot { ep: Episode; el: HTMLElement; overlay?: React.ReactNode; onUnplayable?: () => void }
interface Dock {
  slot: Slot | null;
  /** The episode playing in the floating window after its page closed. */
  floating: { ep: Episode; overlay?: React.ReactNode; onUnplayable?: () => void } | null;
  minimized: boolean;
}
export const useVideoDock = create<Dock>(() => ({ slot: null, floating: null, minimized: false }));

/** The episode page's place for its video. Leaving the page while it plays keeps it playing, floating. */
export function VideoSlot({ ep, overlay, onUnplayable }: Omit<Slot, "el">) {
  const ref = useRef<HTMLDivElement>(null);
  const latestRef = useRef({ overlay, onUnplayable });
  latestRef.current = { overlay, onUnplayable };
  useEffect(() => {
    const el = ref.current!;
    useVideoDock.setState({ slot: { ep, el, overlay, onUnplayable }, floating: null, minimized: false });
    return () => {
      const s = useStore.getState();
      const active = s.current?.id === ep.id && (s.playing || !!s.loadingSince || s.playWhenReady === ep.id);
      const { overlay: ov, onUnplayable: unp } = latestRef.current;
      useVideoDock.setState((d) => (d.slot?.el === el ? { slot: null, floating: active ? { ep, overlay: ov, onUnplayable: unp } : null } : d));
    };
  }, [ep.id]);
  useEffect(() => { useVideoDock.setState((d) => (d.slot?.el === ref.current ? { slot: { ...d.slot!, overlay, onUnplayable } } : d)); }, [overlay, onUnplayable]);
  return <div className="video-slot" ref={ref} />;
}

export function VideoDock() {
  const { slot, floating, minimized } = useVideoDock(useShallow((d) => ({ slot: d.slot, floating: d.floating, minimized: d.minimized })));
  const box = useRef<HTMLDivElement>(null);
  const ep = slot?.ep ?? floating?.ep;
  const theater = useStore((s) => s.theater);
  const playing = useStore((s) => s.playing);
  const current = useStore((s) => s.current);

  const [savedPos, setSavedPos] = useState<FloatPos | null>(() => readFloatPos());
  const [viewport, setViewport] = useState(() => ({ w: window.innerWidth, h: window.innerHeight }));
  const [barVisible, setBarVisible] = useState(false);
  const [dragging, setDragging] = useState(false);
  const lingerTimer = useRef<number | undefined>(undefined);
  const dragCleanup = useRef<(() => void) | null>(null);

  useEffect(() => () => {
    window.clearTimeout(lingerTimer.current);
    dragCleanup.current?.();
    document.body.classList.remove("video-dock-dragging");
  }, []);

  useEffect(() => {
    const onResize = () => setViewport({ w: window.innerWidth, h: window.innerHeight });
    window.addEventListener("resize", onResize, { passive: true });
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const activeFloatSize = minimized ? MINIMIZED_FLOAT_SIZE : DEFAULT_FLOAT_SIZE;
  const floatPos = clampFloatPos(
    savedPos ?? defaultFloatPos(viewport.w, viewport.h, activeFloatSize.w, activeFloatSize.h),
    viewport.w,
    viewport.h,
    activeFloatSize.w,
    activeFloatSize.h,
  );

  // Sync dock geometry only when slot layout, scroll position, or pane widths change (no idle 60fps loop).
  // Keep left/top/width/height rather than transform: a parent transform would break fixed `.video.theater`.
  useEffect(() => {
    const b = box.current;
    if (!b) return;
    if (theater) {
      b.removeAttribute("style");
      return;
    }
    if (!slot) {
      Object.assign(b.style, {
        left: `${floatPos.x}px`,
        top: `${floatPos.y}px`,
        width: `${activeFloatSize.w}px`,
        height: `${activeFloatSize.h}px`,
        clipPath: "",
      });
      return;
    }
    const scroller = slot.el.closest(".ep-left") as HTMLElement | null;
    let raf = 0, last = "";
    const sync = () => {
      raf = 0;
      const r = slot.el.getBoundingClientRect();
      const c = (scroller ?? document.body).getBoundingClientRect();
      const top = Math.max(0, c.top - r.top), bottom = Math.max(0, r.bottom - c.bottom);
      const key = `${r.left},${r.top},${r.width},${r.height},${top},${bottom}`;
      if (key === last) return;
      last = key;
      Object.assign(b.style, {
        left: `${r.left}px`,
        top: `${r.top}px`,
        width: `${r.width}px`,
        height: `${r.height}px`,
        clipPath: top || bottom ? `inset(${top}px 0 ${bottom}px 0 round 12px)` : "",
      });
    };
    const schedule = () => { if (!raf) raf = requestAnimationFrame(sync); };
    sync();
    const ro = new ResizeObserver(schedule);
    ro.observe(slot.el);
    ro.observe(document.documentElement);
    if (scroller) {
      ro.observe(scroller);
      for (const child of scroller.children) ro.observe(child);
    }
    const mo = scroller ? new MutationObserver((muts) => {
      for (const m of muts) {
        for (const n of m.addedNodes) if (n instanceof Element) ro.observe(n);
        for (const n of m.removedNodes) if (n instanceof Element) ro.unobserve(n);
      }
      schedule();
    }) : null;
    mo?.observe(scroller!, { childList: true });
    scroller?.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule, { passive: true });
    const unsubLayout = useLayout.subscribe(schedule);
    return () => {
      if (raf) cancelAnimationFrame(raf);
      ro.disconnect();
      mo?.disconnect();
      scroller?.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      unsubLayout();
    };
  }, [slot, theater, floatPos.x, floatPos.y, activeFloatSize.w, activeFloatSize.h]);

  // A floating video that is paused for good (ended, or another episode took over) goes away.
  useEffect(() => { if (floating && current?.id !== floating.ep.id) useVideoDock.setState({ floating: null, minimized: false }); }, [current?.id]);

  if (!ep) return null;

  const isFloating = !slot && !theater;
  const close = () => {
    const s = useStore.getState();
    if (s.playing) s.player?.toggle();
    useVideoDock.setState({ floating: null, minimized: false });
  };
  const toggleMinimize = () => {
    useVideoDock.setState((d) => ({ minimized: !d.minimized }));
  };
  const togglePlay = () => {
    useStore.getState().player?.toggle();
  };
  const resetPos = () => {
    setSavedPos(null);
    writeFloatPos(null);
  };

  const handlePointerEnter = () => {
    window.clearTimeout(lingerTimer.current);
    setBarVisible(true);
  };
  const handlePointerLeave = () => {
    window.clearTimeout(lingerTimer.current);
    lingerTimer.current = window.setTimeout(() => setBarVisible(false), 350);
  };

  const startDrag = (e: React.PointerEvent<HTMLElement>) => {
    if (!isFloating || e.button !== 0 || !box.current) return;
    if ((e.target as HTMLElement | null)?.closest("button")) return;
    e.preventDefault();
    const el = e.currentTarget;
    const dockEl = box.current;
    const rect = dockEl.getBoundingClientRect();
    const startX = e.clientX;
    const startY = e.clientY;
    const origX = rect.left;
    const origY = rect.top;
    const curSize = minimized ? MINIMIZED_FLOAT_SIZE : DEFAULT_FLOAT_SIZE;
    let latest = { x: origX, y: origY };

    dragCleanup.current?.();
    setDragging(true);
    setBarVisible(true);
    document.body.classList.add("video-dock-dragging");
    try { el.setPointerCapture(e.pointerId); } catch { /* ignore */ }

    const onMove = (ev: PointerEvent) => {
      latest = clampFloatPos(
        { x: origX + (ev.clientX - startX), y: origY + (ev.clientY - startY) },
        window.innerWidth,
        window.innerHeight,
        curSize.w,
        curSize.h,
      );
      dockEl.style.left = `${latest.x}px`;
      dockEl.style.top = `${latest.y}px`;
    };

    const finish = () => {
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerup", finish);
      el.removeEventListener("pointercancel", finish);
      el.removeEventListener("lostpointercapture", finish);
      try { if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId); } catch { /* ignore */ }
      dragCleanup.current = null;
      document.body.classList.remove("video-dock-dragging");
      setDragging(false);
      if (Math.abs(latest.x - origX) > 2 || Math.abs(latest.y - origY) > 2) {
        setSavedPos(latest);
        writeFloatPos(latest);
      }
    };

    el.addEventListener("pointermove", onMove);
    el.addEventListener("pointerup", finish);
    el.addEventListener("pointercancel", finish);
    el.addEventListener("lostpointercapture", finish);
    dragCleanup.current = finish;
  };

  return (
    <div
      ref={box}
      className={`video-dock ${slot ? "docked" : "floating"} ${theater ? "theater-host" : ""} ${isFloating && minimized ? "minimized" : ""} ${dragging ? "dragging" : ""}`}
      onPointerEnter={isFloating ? handlePointerEnter : undefined}
      onPointerLeave={isFloating ? handlePointerLeave : undefined}
    >
      <div className="video-dock-media">
        <YouTubePlayer key={ep.id} ep={ep} overlay={slot?.overlay ?? floating?.overlay} onUnplayable={slot?.onUnplayable ?? floating?.onUnplayable} />
      </div>
      {isFloating && !minimized && (
        <div
          className={`video-float-bar${barVisible || dragging ? " is-visible" : ""}`}
          onPointerDown={startDrag}
          onDoubleClick={resetPos}
        >
          <div className="video-float-grip" aria-label={t("拖动视频窗口（双击复位）")}>
            <GripHorizontal size={14} />
          </div>
          <div className="video-float-actions">
            <Tooltip label={t("收起画面")} side="bottom">
              <button type="button" className="icon-btn sm" aria-label={t("收起画面")} onClick={toggleMinimize}><Minimize2 size={14} /></button>
            </Tooltip>
            <Tooltip label={t("回到这一集")} side="bottom">
              <button type="button" className="icon-btn sm" aria-label={t("回到这一集")} onClick={() => useStore.getState().openEpisode(ep)}><ExternalLink size={14} /></button>
            </Tooltip>
            <Tooltip label={t("停止播放并关闭")} side="bottom">
              <button type="button" className="icon-btn sm" aria-label={t("停止播放并关闭")} onClick={close}><X size={14} /></button>
            </Tooltip>
          </div>
        </div>
      )}
      {isFloating && minimized && (
        <div className="video-float-minibar" onPointerDown={startDrag} onDoubleClick={resetPos}>
          <Tooltip label={playing ? t("暂停") : t("播放")} side="top">
            <button type="button" className="icon-btn sm" aria-label={playing ? t("暂停") : t("播放")} onClick={togglePlay}>
              {playing ? <Pause size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" />}
            </button>
          </Tooltip>
          <span className="video-float-title">{ep.title}</span>
          <div className="video-float-actions">
            <Tooltip label={t("展开画面")} side="top">
              <button type="button" className="icon-btn sm" aria-label={t("展开画面")} onClick={toggleMinimize}><Maximize2 size={13.5} /></button>
            </Tooltip>
            <Tooltip label={t("回到这一集")} side="top">
              <button type="button" className="icon-btn sm" aria-label={t("回到这一集")} onClick={() => useStore.getState().openEpisode(ep)}><ExternalLink size={13.5} /></button>
            </Tooltip>
            <Tooltip label={t("停止播放并关闭")} side="top">
              <button type="button" className="icon-btn sm" aria-label={t("停止播放并关闭")} onClick={close}><X size={13.5} /></button>
            </Tooltip>
          </div>
        </div>
      )}
    </div>
  );
}
