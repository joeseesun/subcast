import js from "@eslint/js";
import tseslint from "typescript-eslint";
import globals from "globals";

// `npm run lint` must exit 0 on the current tree: every rule below is either a
// decision the docs used to state in prose, or a bug-catcher that already
// passes. Anything that would need a cleanup first is a warning, not an error.

export default tseslint.config(
  {
    ignores: ["dist/**", "node_modules/**", "src-tauri/target/**", "src-tauri/gen/**", "public/**", "scripts/zh-dub/**"],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      globals: { ...globals.browser },
      parserOptions: { ecmaFeatures: { jsx: true } },
    },
    rules: {
      // Same-origin and data: fetches are fine; anything else has CORS problems in
      // the WebView (arbitrary RSS hosts) and skips the proxy setting, so it goes
      // through a Tauri command instead. dict.ts is the same-origin exception and
      // says why inline.
      "no-restricted-globals": [
        "error",
        { name: "fetch", message: "Remote fetches belong in Rust: add a Tauri command instead of calling fetch here." },
      ],
      // window.confirm does nothing in WKWebView; use ask() from src/lib/confirm.ts.
      "no-alert": "error",
      // Control characters are exactly what the SubRip/VTT sanitizers strip.
      "no-control-regex": "off",
      // Prettier owns formatting; ESLint owns semantics.
      "@typescript-eslint/no-unused-vars": ["warn", { argsIgnorePattern: "^_", varsIgnorePattern: "^_" }],
      "@typescript-eslint/no-explicit-any": "warn",
      "@typescript-eslint/no-unused-expressions": "warn",
      eqeqeq: ["error", "smart"],
    },
  },
  {
    files: ["src/components/PosterDialog.tsx"],
    rules: {
      // The poster is a canvas data: URL; copying it is not a network request.
      "no-restricted-globals": "off",
    },
  },
  {
    files: ["src/lib/dict.ts"],
    rules: {
      // "/dict/en.json" ships in public/ and is served by the app itself.
      "no-restricted-globals": "off",
    },
  },
  {
    files: ["scripts/**/*.mjs"],
    languageOptions: { globals: { ...globals.node } },
  },
);
