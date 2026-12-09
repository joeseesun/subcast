// Design-token gate for the app stylesheets.
//
//   node scripts/design-tokens.mjs            report violations (exit 1 if any)
//   node scripts/design-tokens.mjs --update   record the current violations as the baseline
//
// Why a baseline: styles.css predates the token layer and carries hundreds of
// literals. Rewriting them all in one commit would change the palette blind, so
// the gate freezes today's set and refuses anything *new*. The file can only
// shrink: `--update` fails when the new list is longer than the old one.
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { relative } from "node:path";
import stylelint from "stylelint";

const ROOT = new URL("..", import.meta.url);
const BASELINE = new URL("stylelint-baseline.json", ROOT);
const FILES = ["src/styles.css", "src/polish.css"];
const TOKENS = "src/tokens.css";

const config = {
  plugins: [new URL("stylelint-rules/use-design-tokens.mjs", ROOT).href],
  rules: { "subcast/use-design-tokens": true },
};

const ROOT_PATH = decodeURIComponent(new URL(".", ROOT).pathname).replace(/^\/([A-Za-z]:)/, "$1");

export async function collect() {
  const res = await stylelint.lint({ files: FILES, config });
  const out = [];
  for (const file of res.results) {
    const rel = relative(ROOT_PATH, file.source).replace(/\\/g, "/");
    for (const w of file.warnings) out.push(`${rel}:${w.line}:${w.column} ${w.rule} ${w.text}`);
  }
  return out.sort();
}

const flagUpdate = process.argv.includes("--update");
const isMain = process.argv[1] && process.argv[1].replace(/\\/g, "/").endsWith("scripts/design-tokens.mjs");
if (isMain) {
  const now = await collect();
  const old = existsSync(BASELINE) ? JSON.parse(readFileSync(BASELINE, "utf8")) : { allowed: [] };
  const allowed = new Set(old.allowed);
  const fresh = now.filter((line) => !allowed.has(line));

  if (flagUpdate) {
    if (now.length > allowed.size && existsSync(BASELINE)) {
      console.error(`design-tokens: refusing to grow the baseline (${allowed.size} → ${now.length}). Fix the new literals instead.`);
      for (const line of fresh) console.error(`  ${line}`);
      process.exit(1);
    }
    writeFileSync(
      BASELINE,
      JSON.stringify({ note: "Frozen violations of subcast/use-design-tokens. Only ever shrinks.", allowed: now }, null, 2) + "\n",
    );
    console.log(`design-tokens: baseline written with ${now.length} entries`);
    process.exit(0);
  }

  // Stale entries mean someone fixed literals: ask for --update so the list keeps shrinking.
  const stale = [...allowed].filter((line) => !now.includes(line));
  if (fresh.length) {
    console.error(`design-tokens: ${fresh.length} new hard-coded value(s):`);
    for (const line of fresh) console.error(`  ${line}`);
    console.error(`\nUse a token from ${TOKENS} instead.`);
    process.exit(1);
  }
  if (stale.length) {
    console.log(`design-tokens: ${stale.length} baseline entry/entries no longer fire — run with --update to shrink the baseline.`);
  }
  console.log(`design-tokens: ok (${now.length} known, 0 new)`);
}
