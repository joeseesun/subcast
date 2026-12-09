// Is there Chinese on this line that still needs t()?
//
// Translated text is the argument of t()/tk()/tx(); everything else Chinese on a
// line is a comment, a Chinese regex (a matcher, not text), or an interface
// string someone forgot to wrap. This is used by scripts/i18n.mjs and has a
// direction guard at the bottom so it can never fail silently.
const CJK = /[\u3400-\u9fff]/;

/** A regex literal, when the line (or the text before it) says a regex may start here. */
const looksLikeRegexStart = (before) => /(?:^|[=(:,!&|?{};[\]>\n]|\breturn|\btypeof|\bcase)\s*$/.test(before);

/**
 * Removes comment text, keeping the code around it on the same line.
 * @param {string} line
 */
const stripComments = (line) => {
  let out = "";
  let i = 0;
  let quote = "";
  while (i < line.length) {
    const ch = line[i];
    const next = line[i + 1];
    if (quote) {
      out += ch;
      if (ch === "\\") {
        out += next ?? "";
        i += 2;
        continue;
      }
      if (ch === quote) quote = "";
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }
    if (ch === "/" && next === "/") break;
    if (ch === "/" && next === "*") {
      const end = line.indexOf("*/", i + 2);
      i = end < 0 ? line.length : end + 2;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
};

/**
 * Removes whole t("…") / tk(`…`) / tx("ctx", "…") calls, brackets balanced, so a
 * slash or a quote inside the key cannot confuse the later passes.
 * @param {string} line
 */
const stripTranslatedCalls = (line) => {
  let out = "";
  let i = 0;
  const re = /\b(?:t|tk|tx)\(/g;
  while (i < line.length) {
    re.lastIndex = i;
    const m = re.exec(line);
    if (!m) {
      out += line.slice(i);
      break;
    }
    // A word character before the name means it is part of a longer identifier.
    if (m.index > 0 && /[\w$.]/.test(line[m.index - 1])) {
      out += line.slice(i, m.index + m[0].length);
      i = m.index + m[0].length;
      continue;
    }
    out += line.slice(i, m.index);
    // Walk to the matching close bracket, respecting strings and escapes.
    let depth = 0;
    let j = m.index + m[0].length - 1;
    let quote = "";
    for (; j < line.length; j += 1) {
      const ch = line[j];
      if (quote) {
        if (ch === "\\") j += 1;
        else if (ch === quote) quote = "";
        continue;
      }
      if (ch === '"' || ch === "'" || ch === "`") quote = ch;
      else if (ch === "(") depth += 1;
      else if (ch === ")") {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    i = j + 1;
  }
  return out;
};

/**
 * Replaces regex literals with a space when they contain Chinese.
 * @param {string} code source text with comments already removed
 */
const stripChineseRegexes = (code) => {
  let out = "";
  let i = 0;
  let quote = "";
  while (i < code.length) {
    const ch = code[i];
    const next = code[i + 1];
    if (quote) {
      out += ch;
      if (ch === "\\") {
        out += next ?? "";
        i += 2;
        continue;
      }
      if (ch === quote) quote = "";
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }
    if (ch === "/" && next !== "/" && next !== "*" && looksLikeRegexStart(out)) {
      let j = i + 1;
      let inClass = false;
      while (j < code.length) {
        const c = code[j];
        if (c === "\\") {
          j += 2;
          continue;
        }
        if (c === "[") inClass = true;
        else if (c === "]") inClass = false;
        else if (c === "/" && !inClass) break;
        else if (c === "\n") break;
        j += 1;
      }
      const literal = code.slice(i, j + 1);
      const flags = code.slice(j + 1, j + 4).match(/^[gimsuy]*/)?.[0] ?? "";
      out += CJK.test(literal) ? " " : literal + flags;
      i = j + 1 + flags.length;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
};

/**
 * @param {string} line one source line, without its terminator
 * @returns {boolean} true when the line holds Chinese that is not translated
 */
export const hasUnwrappedChinese = (line) => {
  // Comment blocks and JSX comments ( {/* … */} ) carry no interface text.
  const withoutBlocks = line.replace(/\{\s*\/\*[\s\S]*?\*\/\s*\}/g, "").replace(/\/\*[\s\S]*?\*\//g, "");
  if (/^\s*(?:\/\/|\/?\*)/.test(withoutBlocks)) return false;
  // A JS string literal that starts on an earlier line (t() wrapped over several
  // lines, a long message split by Prettier) is a continuation, already translated.
  if (/^\s*["'`]/.test(line)) return false;
  // Translated calls first: strip the *arguments* of every t()/tk()/tx() with a
  // bracket-aware walk, so t("a / b") never looks like a regex and t("…", {x})
  // is removed whole. What is left can only be an untranslated string.
  const code = stripChineseRegexes(stripComments(stripTranslatedCalls(withoutBlocks.replace(/\r$/, ""))));
  return CJK.test(code);
};

// Direction guard: a broken stripper either reports every translated string or none
// of them, and neither shows up as a failure on its own.
const SAMPLES = [
  ['t("已静音")', false],
  ['notify(t("音量 {n}%", { n: 50 }))', false],
  ['<p>{t("听出 {a}/{b} 个词", { a: 1, b: 2 })}</p>', false],
  ['tx("folder", "下载")', false],
  ["// 中文注释", false],
  [" * 中文 JSDoc", false],
  ["const CJK = /[一-鿿]/;", false],
  ["const FATAL = /API Key|权限|不存在/.test(msg);", false],
  ['const Q = /(\\?|？|吗)["”]?$/;', false],
  ["const r = s.replace(/\\s+/g, ' ');", false],
  ["const url = 'https://example.com/a/b';", false],
  ["<div>未包裹的中文</div>", true],
  ['notify("裸中文")', true],
];
let broken = false;
for (const [line, expectsUnwrapped] of SAMPLES) {
  if (hasUnwrappedChinese(line) !== expectsUnwrapped) {
    console.error(`i18n: hasUnwrappedChinese got ${JSON.stringify(line)} wrong`);
    broken = true;
  }
}
if (broken) process.exit(1);
