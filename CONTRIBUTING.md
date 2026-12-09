# 参与贡献 / Contributing

**中文**

欢迎提 Issue 和 PR。大一点的改动先开 Issue 说一下想法，避免白做。

提交前跑 `npm run check`。界面文字用 `t("中文原文")`，并补齐 `src/locales/` 的 en / ja / zh-TW
（`node scripts/i18n-check.mjs` 会拦住漏掉的）。PR 里说明改了什么、怎么验证的；界面改动附截图。

提交的代码按本项目的 [AGPL-3.0](LICENSE) 协议发布。

**English**

Issues and pull requests are welcome; for larger changes, open an issue first. Run `npm run check` before
sending a PR, wrap interface text in `t("…")` and add the en / ja / zh-TW entries (`node scripts/i18n-check.mjs`
catches the gaps). Say what changed and how you verified it; attach a screenshot for interface changes.
Contributions are released under the project's AGPL-3.0 license.
