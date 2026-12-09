// Rust side of the app check.
//
//   node scripts/check-rust.mjs
//
// 1. Every command declared in src-tauri/build.rs must also be wired in
//    src-tauri/src/lib.rs. A missing one fails at runtime ("command not found"),
//    not at compile time.
// 2. Every interface port the app may use needs an origin in
//    capabilities/default.json, otherwise all commands break on that port.
// 3. `cargo test --lib`, skipped with a printed note when cargo is absent — a
//    checkout without the Rust toolchain is normal on Windows.
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const read = (p) => readFileSync(fileURLToPath(new URL(`../${p}`, import.meta.url)), "utf8");
let failed = false;

const buildRs = read("src-tauri/build.rs");
const libRs = read("src-tauri/src/lib.rs");
const caps = read("src-tauri/capabilities/default.json");

const declared = [...((buildRs.match(/const COMMANDS[^=]*=\s*&\[([\s\S]*?)\];/) ?? [])[1]?.matchAll(/"([a-z0-9_]+)"/g) ?? [])].map(
  (m) => m[1],
);

// The handler block only: generate_handler![ a, b, c ]
const handlerStart = libRs.indexOf("generate_handler![");
const handlerBlock = handlerStart < 0 ? "" : libRs.slice(handlerStart, libRs.indexOf("]", handlerStart));
const wired = new Set([...handlerBlock.matchAll(/\b([a-z][a-z0-9_]*)\b/g)].map((m) => m[1]));

const missing = declared.filter((cmd) => !wired.has(cmd));
if (handlerStart < 0) {
  console.error("rust: lib.rs has no generate_handler![…] block");
  failed = true;
} else if (missing.length) {
  console.error(`rust: declared in build.rs, never wired in lib.rs: ${missing.join(", ")}`);
  failed = true;
}

const ports = Number((libRs.match(/const UI_PORTS:\s*u16\s*=\s*(\d+)/) ?? [])[1] ?? 0);
const localPort = Number((libRs.match(/const LOCAL_PORT:\s*u16\s*=\s*(\d+)/) ?? [])[1] ?? 0);
if (ports && localPort) {
  const absent = [];
  for (let i = 0; i < ports; i += 1) {
    if (!caps.includes(`"http://localhost:${localPort + i}"`)) absent.push(localPort + i);
  }
  if (absent.length) {
    console.error(`rust: port(s) without a capabilities/default.json origin: ${absent.join(", ")}`);
    failed = true;
  }
}

const hasCargo = spawnSync("cargo", ["--version"], { encoding: "utf8", shell: process.platform === "win32" }).status === 0;
if (!hasCargo) {
  console.log("rust: cargo not on PATH — lib tests skipped (CI has it)");
} else {
  const test = spawnSync("cargo", ["test", "--quiet", "--lib"], {
    cwd: fileURLToPath(new URL("../src-tauri", import.meta.url)),
    stdio: "inherit",
    shell: process.platform === "win32",
  });
  if (test.status !== 0) {
    console.error("rust: cargo test --lib failed");
    failed = true;
  }
}

if (failed) process.exit(1);
console.log("rust: ok");
