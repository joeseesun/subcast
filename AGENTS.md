# Agent notes for SubCast

`npm run check` is the gate: format, eslint, design tokens, tsc, i18n, vitest, secrets, rust.

- **Releases**: pick the channel in [docs/RELEASING.md](docs/RELEASING.md). Interface only → `scripts/ui-release.sh`; anything in `src-tauri/` → app release.
- **Architecture**: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
- **Local test build**: `scripts/dev-app.sh` signs with the Developer ID, so the Keychain stops asking for the login password on every build.
- **Git**: short branch → PR → merge commit; never push to `main`.
- **Design**: colour, radius and spacing come from `src/tokens.css`; `stylelint-baseline.json` may only shrink. No vertical side-stripe accents.
- Reply to the owner in Chinese.
