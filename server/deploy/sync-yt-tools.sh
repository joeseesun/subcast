#!/usr/bin/env bash
# Mirrors QuickJS-ng and BgUtil Rust PO-Token provider assets for SubCast
# (https://subcast.qiaomu.ai/tools/qjs/ and .../tools/bgutil-pot/).
# Files are copied as regular files (no symlinks) because Nginx serves /tools/ with disable_symlinks on.
set -euo pipefail

TOOLS_ROOT="${TOOLS_ROOT:-/var/www/subcast-tools}"
QJS_VERSION="${QJS_VERSION:-v0.18.0}"
QJS_BASE="https://github.com/quickjs-ng/quickjs/releases/download/${QJS_VERSION}"
QJS_FILES=(
  qjs-darwin-arm64
  qjs-darwin-x86_64
  qjs-windows-x86_64.exe
  qjs-windows-x86.exe
  qjs-linux-aarch64
  qjs-linux-x86_64
)

BGUTIL_VERSION="${BGUTIL_VERSION:-v0.8.1}"
BGUTIL_BASE="https://github.com/jim60105/bgutil-ytdlp-pot-provider-rs/releases/download/${BGUTIL_VERSION}"
BGUTIL_FILES=(
  bgutil-pot-macos-aarch64
  bgutil-pot-macos-x86_64
  bgutil-pot-windows-x86_64.exe
  bgutil-pot-linux-aarch64
  bgutil-pot-linux-x86_64
  bgutil-ytdlp-pot-provider-rs.zip
)

sync_group() {
  local name="$1" version="$2" base="$3"; shift 3
  local files=("$@")
  local dest="${TOOLS_ROOT}/${name}"
  mkdir -p "$dest"
  chmod 755 "$dest"
  if [ "$(cat "${dest}/VERSION" 2>/dev/null || true)" = "$version" ] && [ "${FORCE:-0}" != 1 ]; then
    local missing=0
    for f in "${files[@]}"; do
      [ -f "${dest}/${f}" ] || missing=1
    done
    if [ "$missing" = 0 ]; then
      echo "${name} already at ${version}"
      return 0
    fi
  fi

  local work
  work=$(mktemp -d)
  trap "rm -rf '$work'" RETURN

  for f in "${files[@]}"; do
    echo "downloading ${name}/${f} (${version})"
    curl -fsSL --retry 3 --connect-timeout 15 --max-time 300 -o "${work}/${f}" "${base}/${f}"
    if [[ "$f" == *.zip ]]; then
      python3 - "${work}/${f}" <<'PY'
import sys, zipfile
p = sys.argv[1]
with zipfile.ZipFile(p) as z:
    names = set(z.namelist())
    need = {
        "yt_dlp_plugins/extractor/getpot_bgutil.py",
        "yt_dlp_plugins/extractor/getpot_bgutil_cli.py",
    }
    missing = need - names
    if missing:
        raise SystemExit(f"zip {p} missing: {sorted(missing)}")
    bad = z.testzip()
    if bad is not None:
        raise SystemExit(f"zip {p} corrupt member: {bad}")
PY
    else
      local size
      size=$(stat -c%s "${work}/${f}" 2>/dev/null || stat -f%z "${work}/${f}")
      if [ "$size" -lt 102400 ]; then
        echo "file too small: ${f} (${size} bytes)" >&2
        return 1
      fi
    fi
    chmod 644 "${work}/${f}"
  done

  for f in "${files[@]}"; do
    mv -f "${work}/${f}" "${dest}/${f}"
  done
  printf '%s\n' "$version" > "${dest}/VERSION.tmp"
  chmod 644 "${dest}/VERSION.tmp"
  mv -f "${dest}/VERSION.tmp" "${dest}/VERSION"
  echo "$(date -u +%FT%TZ) mirrored ${name} ${version}"
}

sync_group "qjs" "$QJS_VERSION" "$QJS_BASE" "${QJS_FILES[@]}"
sync_group "bgutil-pot" "$BGUTIL_VERSION" "$BGUTIL_BASE" "${BGUTIL_FILES[@]}"
