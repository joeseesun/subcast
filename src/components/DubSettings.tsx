/**
 * [INPUT]: depends on the store (settings, saveSettings, notify); dubTest/clearDubCache from ../lib/api; DUB_MODEL,
 *          DUB_PROMPT from ../lib/settings; KeyField, TextField; stopDub from ../lib/dub.
 * [OUTPUT]: exports DubSettings, the 设置 › AI 配音 page.
 * [POS]: everything AI 配音 needs, top to bottom in the order a first-time user does it: key, activate the model,
 *        test; then one style switch; the model id, concurrency and prompt stay folded under 高级. The model is a
 *        setting of its own (not a 朗读 engine): it voices episodes in the speaker's voice, not text in a preset one.
 * [PROTOCOL]: Update this header on change, then check CLAUDE.md
 */
import { useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { Check, ChevronDown, ExternalLink, Languages, Loader2, Volume2 } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { convertFileSrc } from "@tauri-apps/api/core";
import { api } from "../lib/api";
import { DUB_MODEL, DUB_PROMPT, type DubConfig } from "../lib/settings";
import { stopDub } from "../lib/dub";
import { useStore } from "../store";
import { t, tr } from "../lib/i18n";
import { KeyField } from "./KeyField";
import { TextField } from "./TextField";

const KEY_URL = "https://ark.volcengine.com/region:cn-beijing/apikey";
const OPEN_URL = "https://ark.volcengine.com/region:cn-beijing/openManagement?LLM=%7B%7D&advancedActiveKey=model";
const DOC_URL = "https://ark.volcengine.com/region:cn-beijing/docs/seed-audio-1-5";

export function DubSettings() {
  const { settings, saveSettings, notify } = useStore(useShallow((s) => ({ settings: s.settings, saveSettings: s.saveSettings, notify: s.notify })));
  const dub = settings.dub;
  const save = (patch: Partial<DubConfig>) => void saveSettings({ dub: { ...dub, ...patch } });
  const [test, setTest] = useState<{ state: "idle" | "busy" | "ok" | "error"; msg?: string }>({ state: "idle" });
  const [advanced, setAdvanced] = useState(false);

  const runTest = async () => {
    setTest({ state: "busy" });
    try {
      const r = await api.dubTest(dub.model);
      setTest({ state: "ok" });
      void new Audio(convertFileSrc(r.path)).play().catch(() => {});
    } catch (e) {
      setTest({ state: "error", msg: String(e) });
    }
  };

  return (
    <>
      <section className="setup-block">
        <p className="setup-title"><Languages size={15} /> {t("AI 中文配音")}</p>
        <p className="muted small">
          {t("用原主播的声音和语气，把外语节目说成中文。设好后，在播放条点")} <Languages size={12} className="inline-icon" /> {t("开启。")}
        </p>
        <p className="muted small">{t("由火山方舟 Seed-Audio 1.5 生成。只生成你听到的部分，按生成的音频时长计费；配好的句子存在本机，重听不再收费。")}</p>

        <ol className="dub-steps">
          <li>
            <p className="sg-title">{t("填写火山方舟 API Key")}</p>
            <p className="muted small">{t("在方舟控制台的「API Key 管理」创建。注意不是豆包语音的 Key。")}</p>
            <KeyField account="dub.ark" placeholder={t("方舟 API Key")} shared={{ account: "doubao", name: t("豆包（火山方舟）") }} />
            <button type="button" className="link-btn" onClick={() => void openUrl(KEY_URL)}>{t("获取 API Key")} <ExternalLink size={12} /></button>
          </li>
          <li>
            <p className="sg-title">{t("开通 Seed-Audio 1.5 模型")}</p>
            <p className="muted small">{t("第一次用要在方舟「开通管理」里点一次开通，否则会提示没有开通。")}</p>
            <button type="button" className="link-btn" onClick={() => void openUrl(OPEN_URL)}>{t("去开通")} <ExternalLink size={12} /></button>
          </li>
          <li>
            <p className="sg-title">{t("测试一下")}</p>
            <p className="muted small">{t("生成一句很短的话并播放，能听到就说明 Key 和模型都没问题。")}</p>
            <div className="dub-test">
              <button type="button" className="btn sm" disabled={test.state === "busy"} onClick={() => void runTest()}>
                {test.state === "busy" ? <Loader2 size={13} className="spin" /> : <Volume2 size={13} />} {t("测试连接")}
              </button>
              {test.state === "ok" && <span className="ok-text small"><Check size={13} /> {t("可以用了")}</span>}
            </div>
            {test.state === "error" && test.msg && <p className="dub-error">{tr(test.msg)}</p>}
          </li>
        </ol>
      </section>

      <section className="setup-block">
        <p className="setup-title">{t("配音风格")}</p>
        <div className="ls-group">
          <div className="ls-row sg-row">
            <div className="sg-text">
              <p className="sg-title">{t("改成中国人的说法")}</p>
              <p className="muted small sg-sub">{t("先用 AI 模型把字幕译文改成中文主持人的口语，再配音；字幕栏也显示改写后的台词。关掉则照字幕译文念。")}</p>
            </div>
            <button type="button" role="switch" aria-checked={dub.rewrite} aria-label={t("改成中国人的说法")} className={`switch ${dub.rewrite ? "on" : ""}`} onClick={() => save({ rewrite: !dub.rewrite })}><span /></button>
          </div>
          <p className="muted small">{t("每句的情绪和语气提示也由 AI 模型来写，用的是「设置 › AI」里的翻译模型。")}</p>
        </div>
      </section>

      <section className="setup-block">
        <div className="ls-group">
          <button type="button" className="sg-fold-btn" aria-expanded={advanced} onClick={() => setAdvanced(!advanced)}>
            <span>{t("高级")}</span>
            <span className="muted small">{!dub.model.trim() || dub.model.trim() === DUB_MODEL ? t("默认模型") : dub.model}</span>
            <ChevronDown size={14} className={advanced ? "flip" : ""} />
          </button>
          {advanced && (
            <div className="sg-fold-body dub-adv">
              <div className="dub-field">
                <span className="sg-title">{t("模型 ID")}</span>
                <TextField size="sm" aria-label={t("模型 ID")} value={dub.model} placeholder={DUB_MODEL} onValue={(v) => save({ model: v })} />
                <span className="muted small">{t("填模型 ID，或方舟的推理接入点 ID（ep-…）。新版本发布后改这里即可。")}</span>
              </div>
              <div className="dub-field">
                <span className="sg-title">{t("同时生成")}</span>
                <select aria-label={t("同时生成")} value={dub.jobs} onChange={(e) => save({ jobs: Number(e.target.value) })}>
                  {[1, 2, 3, 4, 5].map((n) => <option key={n} value={n}>{t("{n} 句", { n })}</option>)}
                </select>
                <span className="muted small">{t("方舟每个账号最多同时 5 个请求。")}</span>
              </div>
              <div className="dub-field">
                <span className="sg-title">{t("配音提示词")}</span>
                <textarea aria-label={t("配音提示词")} className="cp-instr" rows={6} value={dub.prompt} onChange={(e) => save({ prompt: e.target.value })} />
                <span className="muted small">
                  {t("{line} 是这句台词，{emo} 是这句的表演提示，@音频1 是这句的原声。")}
                  {dub.prompt !== DUB_PROMPT && <> <button type="button" className="link-btn" onClick={() => save({ prompt: DUB_PROMPT })}>{t("恢复默认")}</button></>}
                </span>
              </div>
              <div className="dub-test">
                <button type="button" className="btn ghost sm" onClick={async () => { stopDub(); await api.clearDubCache(); notify(t("已清除生成的配音")); }}>{t("清除已生成的配音")}</button>
                <button type="button" className="link-btn" onClick={() => void openUrl(DOC_URL)}>{t("模型文档")} <ExternalLink size={12} /></button>
              </div>
            </div>
          )}
        </div>
      </section>
    </>
  );
}
