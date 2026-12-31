// [INPUT]: 读取 yt-dlp、JS 运行时和 YouTube 验证组件状态。
// [OUTPUT]: 展示组件版本与状态，提供检查更新与修复重装操作。
// [POS]: 设置页「通用」中的 YouTube 提取组件卡片。
// [PROTOCOL]: Update this header on change, then check AGENTS.md
import { useEffect, useState } from "react";
import { Check, Loader2, RefreshCw, RotateCcw } from "lucide-react";
import { api, errorText, type MediaToolchainStatus } from "../lib/api";
import { t } from "../lib/i18n";

export function MediaToolchainCard() {
  const [status, setStatus] = useState<MediaToolchainStatus | null>(null);
  const [busy, setBusy] = useState<"update" | "repair" | null>(null);
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    let alive = true;
    api.mediaToolchainStatus().then((st) => { if (alive) setStatus(st); }).catch(() => {});
    return () => { alive = false; };
  }, []);

  const run = async (repair: boolean) => {
    setBusy(repair ? "repair" : "update");
    setFeedback(null);
    try {
      const report = await api.updateMediaToolchain(repair);
      setStatus(report.status);
      const ver = report.currentVersion ? ` ${report.currentVersion}` : "";
      if (report.action === "updated" || report.action === "installed") {
        setFeedback({ ok: true, text: repair ? t("已修复并更新至{ver}", { ver }) : t("已更新至{ver}", { ver }) });
      } else if (report.companionUpdated) {
        setFeedback({ ok: true, text: t("辅助组件已更新") });
      } else {
        setFeedback({ ok: true, text: t("已是最新{ver}", { ver }) });
      }
    } catch (e) {
      setFeedback({ ok: false, text: errorText(e) });
      api.mediaToolchainStatus().then(setStatus).catch(() => {});
    } finally {
      setBusy(null);
    }
  };

  const ytdlpText = !status ? "…"
    : !status.ytdlp.installed ? t("按需自动安装")
    : [
        status.ytdlp.version ?? "—",
        status.ytdlp.managed ? t("内置管理") : t("系统"),
      ].join(" · ");

  const jsText = !status ? "…"
    : !status.jsRuntime.ready ? t("按需自动安装")
    : [
        status.jsRuntime.version ? `${status.jsRuntime.kind ?? "js"} ${status.jsRuntime.version}` : (status.jsRuntime.kind ?? "js"),
        status.jsRuntime.managed ? t("内置管理") : t("系统"),
      ].join(" · ");

  const potText = !status ? "…"
    : !status.potProvider.ready ? t("按需自动安装")
    : (status.potProvider.version ?? t("已安装"));

  return (
    <section className="setup-block">
      <p className="setup-title">{t("YouTube 提取组件")}</p>
      <div className="ls-group">
        <div className="ls-row">
          <span className="ls-label">{t("下载组件 yt-dlp")}</span>
          <span className="muted small">{ytdlpText}</span>
        </div>
        <div className="ls-row">
          <span className="ls-label">{t("JS 运行时")}</span>
          <span className="muted small">{jsText}</span>
        </div>
        <div className="ls-row">
          <span className="ls-label">{t("YouTube 验证组件")}</span>
          <span className="muted small">{potText}</span>
        </div>
        <div className="ls-row sg-block-row">
          <div className="row-actions">
            <button type="button" className="btn sm" disabled={!!busy} onClick={() => void run(false)}>
              {busy === "update" ? <Loader2 size={13} className="spin" /> : <RefreshCw size={13} />} {busy === "update" ? t("检查中…") : t("检查更新")}
            </button>
            <button type="button" className="btn ghost sm" disabled={!!busy} onClick={() => void run(true)}>
              {busy === "repair" ? <Loader2 size={13} className="spin" /> : <RotateCcw size={13} />} {busy === "repair" ? t("修复中…") : t("修复重装")}
            </button>
            {feedback && (
              <span className={feedback.ok ? "ok-text small" : "error-text small"}>
                {feedback.ok && <Check size={12} style={{ verticalAlign: "-2px", marginRight: 4 }} />}
                {feedback.text}
              </span>
            )}
          </div>
          {status?.ytdlp.lastError && !feedback && (
            <p className="error-text small" style={{ marginTop: 6 }}>{status.ytdlp.lastError}</p>
          )}
        </div>
      </div>
    </section>
  );
}
