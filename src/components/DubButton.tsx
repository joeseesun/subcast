/**
 * [INPUT]: depends on useDub, startDub, stopDub, isDubFatal from ../lib/dub; hasApiKey from ../lib/api; the store
 *          for the current episode and openSettings; Popover and Tooltip.
 * [OUTPUT]: exports DubButton, the player bar's AI 配音 switch.
 * [POS]: the one place a listener turns AI 配音 on or off. The popover says what it does, what it costs and what
 *        it is doing now; anything to configure is one click away in 设置 › AI 配音 (DubSettings.tsx).
 * [PROTOCOL]: Update this header on change, then check CLAUDE.md
 */
import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { Languages, Loader2 } from "lucide-react";
import { api } from "../lib/api";
import { isDubFatal, startDub, stopDub, useDub } from "../lib/dub";
import { useStore } from "../store";
import { t, tr } from "../lib/i18n";
import { Popover } from "./Popover";
import { Tooltip } from "./Tooltip";

/** Whether a key AI 配音 can use is saved: its own, or the one for 豆包（火山方舟）. */
export async function hasDubKey(): Promise<boolean> {
  const [own, shared] = await Promise.all([api.hasApiKey("dub.ark"), api.hasApiKey("doubao")]);
  return own || shared;
}

export function DubButton() {
  const { phase, busy, waiting, error, readyCount, total, mine } = useDub(useShallow((d) => ({
    phase: d.phase, busy: d.busy, waiting: d.waiting, error: d.error,
    readyCount: Object.keys(d.ready).length, total: d.lines.filter((l) => l.zh).length,
    mine: d.episodeId === useStore.getState().current?.id,
  })));
  const openSettings = useStore((s) => s.openSettings);
  const [open, setOpen] = useState(false);
  const [hasKey, setHasKey] = useState<boolean | null>(null);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => { if (open) void hasDubKey().then(setHasKey); }, [open]);
  // An error that needs the user (key, model) opens the popover, so it is seen.
  useEffect(() => { if (phase === "error" && error && isDubFatal(error)) setOpen(true); }, [phase, error]);

  const on = mine && (phase === "on" || phase === "preparing");
  const loading = on && (phase === "preparing" || waiting);
  const goSettings = () => { setOpen(false); openSettings("dub"); };

  return (
    <div className="pop-wrap" ref={box}>
      <Tooltip label={on ? t("AI 配音：开") : t("AI 中文配音")} disabled={open}>
        <button
          type="button"
          className={`icon-btn dub-btn ${on ? "on" : ""}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={t("AI 中文配音")}
          onClick={() => setOpen((v) => !v)}
        >
          {loading ? <Loader2 size={15} className="spin" /> : <Languages size={15} />}
        </button>
      </Tooltip>
      <Popover open={open} onClose={() => setOpen(false)} anchorRef={box} align="right" side="top" gap={8} className="pop-card dub-pop" role="dialog">
        <p className="pop-title">{t("AI 中文配音")}</p>
        <p className="dub-lede">{t("用原主播的声音和语气，把这一集说成中文。")}</p>
        {mine && phase === "error" && error && <p className="dub-error">{tr(error)}</p>}
        {on && (
          <p className="dub-status">
            {waiting || phase === "preparing"
              ? t("正在生成接下来的几句，稍等…")
              : t("已配好 {n}/{total} 句", { n: readyCount, total })}
            {busy > 0 && !waiting && phase !== "preparing" ? ` · ${t("正在生成 {n} 句", { n: busy })}` : ""}
          </p>
        )}
        {hasKey === false && !on ? (
          <>
            <p className="dub-status">{t("还没有火山方舟 API Key。")}</p>
            <button type="button" className="btn primary sm" onClick={goSettings}>{t("去设置")}</button>
          </>
        ) : on ? (
          <button type="button" className="btn sm" onClick={() => stopDub()}>{t("关闭配音，听原声")}</button>
        ) : (
          <button type="button" className="btn primary sm" disabled={hasKey == null} onClick={() => { void startDub(); }}>{t("开始配音")}</button>
        )}
        <p className="dub-note">{t("只生成你听到的部分，按生成的音频时长计费；配好的句子存在本机，重听不再收费。")}</p>
        <button type="button" className="link-btn small" onClick={goSettings}>{t("配音设置")}</button>
      </Popover>
    </div>
  );
}
