// Interface text must go through t()/tx() with a dictionary entry in en, ja and zh-TW.
//
//   node scripts/i18n-check.mjs   fail on: an unwrapped Chinese string, a missing
//                                 translation, or a dictionary entry nothing uses
//
// scripts/i18n.mjs is the report (--keys, --strict). This script is the gate;
// keeping it separate keeps the report's looser exit code out of the way.
import { spawnSync } from "node:child_process";

const r = spawnSync(process.execPath, ["scripts/i18n.mjs", "--strict"], { encoding: "utf8" });
process.stdout.write(r.stdout ?? "");
process.stderr.write(r.stderr ?? "");

const out = r.stdout ?? "";
const unwrapped = Number((out.match(/^Unwrapped Chinese strings \((\d+)\)/m) ?? [])[1] ?? 0);
const missing = [...out.matchAll(/^\w[\w-]*: (\d+) missing$/gm)].map((m) => Number(m[1]));
const unused = [...out.matchAll(/^\w[\w-]*: (\d+) unused$/gm)].map((m) => Number(m[1]));

if (r.status !== 0 || unwrapped || missing.length || unused.length) {
  const bits = [];
  if (unwrapped) bits.push(`${unwrapped} unwrapped Chinese string(s)`);
  if (missing.length) bits.push(`${missing.length} language(s) missing entries`);
  if (unused.length) bits.push(`${unused.length} dictionary(ies) with unused entries`);
  console.error(`\ni18n: ${bits.length ? bits.join(", ") : "i18n.mjs failed"}`);
  process.exit(1);
}
console.log("\ni18n: ok");
