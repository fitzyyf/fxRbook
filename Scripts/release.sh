#!/usr/bin/env bash
# 阅伴（FxRbook）自动发版脚本（供维护者 Agent 自己执行）：
#   ./Scripts/release.sh <版本号> "<标题>" [--dry-run]
# 产物：完整包 fxrbook-vX.Y.Z-macos-arm64.zip + 最近基线增量 fxrbook-<from>-to-<to>.delta.zip + update-manifest.json
# 所有增量在发布前必须通过「基线包重构 + 逐文件 SHA-256 + codesign 严格校验」自验，通不过的不放入清单（宁可不发增量也不发坏增量）。
set -euo pipefail

REPO="fitzyyf/fxRbook"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

RAW_VER="${1:-}"
TITLE="${2:-版本更新}"
DRY_RUN=0
PRERELEASE=0
for a in "$@"; do
  if [ "$a" = "--dry-run" ]; then DRY_RUN=1; fi
  if [ "$a" = "--prerelease" ]; then PRERELEASE=1; fi
done

if [ -z "$RAW_VER" ] || [[ "$RAW_VER" == --* ]]; then
  echo "用法: ./Scripts/release.sh <版本号> \"<标题>\" [--dry-run]" >&2
  exit 64
fi
VERSION="${RAW_VER#v}"
TAG="v${VERSION}"
WORK="$(mktemp -d /tmp/fxr_release_XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

run_timeout() {
  python3 - "$@" <<'PY'
import subprocess, sys
t = int(sys.argv[1])
try:
    r = subprocess.run(sys.argv[2:], timeout=t)
    sys.exit(r.returncode)
except subprocess.TimeoutExpired:
    sys.exit(124)
PY
}

echo "==> 0/6 同步版本号到 Cargo.toml：${VERSION}"
python3 - "$VERSION" <<'PY'
import re, sys
from pathlib import Path
v = sys.argv[1]
p = Path('Cargo.toml')
s = p.read_text(encoding='utf-8')
s = re.sub(r'^version = "[^"]+"', f'version = "{v}"', s, count=1, flags=re.M)
p.write_text(s, encoding='utf-8')
PY

echo "==> 1/6 全量测试 + 零警告编译检查"
cargo test --lib
cargo check --all-targets > "$WORK/check.log" 2>&1
W_COUNT=$( { grep '^warning:' "$WORK/check.log" || true; } | { grep -v 'generated' || true; } | wc -l | tr -d ' ')
if [ "$W_COUNT" != "0" ]; then
  echo "存在 $W_COUNT 条编译警告，拒绝发版：" >&2
  grep -A 4 '^warning' "$WORK/check.log" | head -30 >&2
  exit 1
fi

echo "==> 2/6 构建签名正式包与 fxpack 工具"
./Scripts/build-app.sh
cargo build --release --bin fxpack

APP_DIR="$ROOT/dist/阅伴.app"
BUILT_VER=$(./target/release/fxpack version --app "$APP_DIR")
if [ "$BUILT_VER" != "$VERSION" ]; then
  echo "打包版本 ${BUILT_VER} 与目标 ${VERSION} 不一致" >&2
  exit 1
fi
codesign --verify --deep --strict "$APP_DIR"

ASSETS_DIR="$WORK/assets"
mkdir -p "$ASSETS_DIR"
FULL_NAME="fxrbook-v${VERSION}-macos-arm64.zip"
ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$ASSETS_DIR/$FULL_NAME"
FULL_SHA=$(shasum -a 256 "$ASSETS_DIR/$FULL_NAME" | awk '{print $1}')

echo "==> 3/6 为最近历史版本生成并自验增量包"
DELTAS_JSON="$WORK/deltas.json"
echo "[]" > "$DELTAS_JSON"

if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  while IFS= read -r PTAG; do
    [ -z "$PTAG" ] && continue
    PVER="${PTAG#v}"
    PDIR="$WORK/prev_${PVER}"
    mkdir -p "$PDIR"
    # 找该 Release 的完整包资产名（排除增量包）
    FULL_ASSET=$(gh release view "$PTAG" --repo "$REPO" --json assets --jq '.assets[].name' | grep -- '-macos-arm64\.zip$' | grep -v '\.delta' | grep -v -- 'to-' | head -1 || true)
    if [ -z "$FULL_ASSET" ]; then
      echo "  跳过 ${PVER}：未找到旧完整包资产"
      continue
    fi
    CACHE_DIR="$HOME/.cache/fxrbook-baseline-zips/${PTAG}"
    mkdir -p "$CACHE_DIR"
    CACHED_ZIP="$CACHE_DIR/$FULL_ASSET"
    if [ ! -s "$CACHED_ZIP" ]; then
      DL_URL="https://github.com/${REPO}/releases/download/${PTAG}/${FULL_ASSET}"
      PROXY_URL="$(git config --get http.https://github.com.proxy || true)"
      if [ -n "$PROXY_URL" ]; then
        if ! curl -fL --connect-timeout 15 --max-time 200 --speed-limit 20480 --speed-time 25 -x "$PROXY_URL" -o "$CACHED_ZIP.part" "$DL_URL"; then
          rm -f "$CACHED_ZIP.part"
          echo "  skip baseline ${PVER}: download timeout (release continues, client falls back to full zip)"
          continue
        fi
      else
        if ! curl -fL --connect-timeout 15 --max-time 200 --speed-limit 20480 --speed-time 25 -o "$CACHED_ZIP.part" "$DL_URL"; then
          rm -f "$CACHED_ZIP.part"
          echo "  skip baseline ${PVER}: download timeout (release continues, client falls back to full zip)"
          continue
        fi
      fi
      mv "$CACHED_ZIP.part" "$CACHED_ZIP"
    fi
    cp "$CACHED_ZIP" "$PDIR/$FULL_ASSET"
    mkdir -p "$PDIR/unz"
    ditto -x -k "$PDIR/$FULL_ASSET" "$PDIR/unz"
    OLD_APP=""
    for cand in "$PDIR/unz"/*.app; do
      if [ -d "$cand" ]; then OLD_APP="$cand"; break; fi
    done
    if [ -z "$OLD_APP" ]; then
      echo "  跳过 ${PVER}：解压后未找到 .app"
      continue
    fi
    # 基线包必须版本匹配且签名完好才值得做增量
    OV=$(./target/release/fxpack version --app "$OLD_APP" 2>/dev/null || echo "")
    if [ "$OV" != "$PVER" ] || ! codesign --verify --deep --strict "$OLD_APP" 2>/dev/null; then
      echo "  跳过 ${PVER}：基线包版本或签名校验不通过"
      continue
    fi
    D_NAME="fxrbook-${PVER}-to-${VERSION}.delta.zip"
    D_PATH="$ASSETS_DIR/$D_NAME"
    ./target/release/fxpack make-delta --old "$OLD_APP" --new "$APP_DIR" --out "$D_PATH"
    # 发布前自验：在独立暂存目录重构并严格 codesign 校验
    if ./target/release/fxpack apply-delta --old "$OLD_APP" --delta "$D_PATH" --out "$PDIR/verify.app" --check-codesign; then
      D_SHA=$(shasum -a 256 "$D_PATH" | awk '{print $1}')
      python3 - "$DELTAS_JSON" "$PVER" "$D_NAME" "$D_SHA" <<'PY'
import json, sys
p, fv, name, sha = sys.argv[1:5]
arr = json.load(open(p, encoding='utf-8'))
arr.append({'from': fv, 'asset': name, 'sha256': sha})
json.dump(arr, open(p, 'w', encoding='utf-8'), ensure_ascii=False, indent=2)
PY
      echo "  增量自验通过：${PVER} -> ${VERSION} ($(ls -lh "$D_PATH" | awk '{print $5}'))"
    else
      rm -f "$D_PATH"
      echo "  警告：${PVER} -> ${VERSION} 增量自验未通过，已剔除该增量（用户将走全量）" >&2
    fi
  done < <(gh release list --repo "$REPO" --limit 6 --exclude-drafts --json tagName --jq '.[].tagName' | grep -v "^${TAG}$" | head -3 || true)
else
  echo "  gh 未登录，跳过增量生成（仅生成全量与空增量清单）"
fi

python3 - "$WORK/manifest.json" "$VERSION" "$FULL_NAME" "$FULL_SHA" "$DELTAS_JSON" <<'PY'
import json, sys
out, ver, full_name, full_sha, dpath = sys.argv[1:6]
m = {'version': ver, 'asset_full': full_name, 'full_sha256': full_sha, 'deltas': json.load(open(dpath, encoding='utf-8'))}
json.dump(m, open(out, 'w', encoding='utf-8'), ensure_ascii=False, indent=2)
PY
cp "$WORK/manifest.json" "$ASSETS_DIR/update-manifest.json"

DELTA_LINES=$(python3 - "$ASSETS_DIR" "$DELTAS_JSON" "$FULL_NAME" <<'PY'
import os, sys, json
adir, dpath, fname = sys.argv[1:4]
full_sz = os.path.getsize(os.path.join(adir, fname))
lines = [f'- 官方完整包 `{fname}`：{full_sz/1024/1024:.2f} MB']
for d in json.load(open(dpath, encoding='utf-8')):
    sz = os.path.getsize(os.path.join(adir, d['asset']))
    pct = (1 - sz/full_sz)*100
    lines.append(f'- 增量包 `{d["asset"]}`：{sz/1024:.0f} KB（较全量减小 {pct:.1f}%）')
print('\n'.join(lines))
PY
)

cat > "$WORK/release_notes.md" <<EOF
## 阅伴 v${VERSION} — ${TITLE}

### 更新与安装包
${DELTA_LINES}

### 升级策略
- **增量优先**：只使用与当前版本严格同基线的增量包，重构后逐文件 SHA-256 与 codesign 严格核验；
- **失败自动全量**：无当前基线增量、跨版本、增量下载或合并校验失败时，自动改用官方完整包；
- **原子换入与保护原包**：全部在暂存区校验通过后原子替换，异常不会损坏原有应用。
- 应用内入口：书架点「设置」进入「更新」分组点「检查更新」（或发现新版本时顶部出现的「立即升级」提示）。

### 手动下载说明
首次安装或手动覆盖请下载 \`${FULL_NAME}\`（Apple Silicon arm64）。本包为 ad-hoc 签名（未公证），首次打开如提示「无法验证开发者」，请在 macOS「系统设置 → 隐私与安全性」点击「仍要打开」，或右键「打开」。
EOF

echo "==> 4/6 本地 Release 资产汇总"
ls -lh "$ASSETS_DIR"
cat "$ASSETS_DIR/update-manifest.json"

if [ "$DRY_RUN" = "1" ]; then
  echo "==> --dry-run 模式完成，未 commit / push / 发布 GitHub Release。资产副本留在 $ROOT/dist/"
  cp "$ASSETS_DIR"/* "$ROOT/dist/"
  exit 0
fi

echo "==> 5/6 提交代码并推送 main 与标签 $TAG"
git add -A
git diff --cached --quiet || git commit -m "release: ${TAG} — ${TITLE}"
git -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=30 push origin main
if git rev-parse "$TAG" >/dev/null 2>&1; then
  git tag -f "$TAG"
else
  git tag "$TAG"
fi
git -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=30 push origin "$TAG"

echo "==> 6/6 创建/更新 GitHub Release"
ARGS=()
for f in "$ASSETS_DIR"/*; do
  [ -f "$f" ] && ARGS+=("$f")
done

if [ "$PRERELEASE" = "1" ]; then
  if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    run_timeout 600 gh release upload "$TAG" "${ARGS[@]}" --repo "$REPO" --clobber
    run_timeout 60 gh release edit "$TAG" --repo "$REPO" --title "阅伴 ${TAG} — ${TITLE}（预览版）" --notes-file "$WORK/release_notes.md" --prerelease=true --latest=false
  else
    run_timeout 600 gh release create "$TAG" "${ARGS[@]}" --repo "$REPO" --title "阅伴 ${TAG} — ${TITLE}（预览版）" --notes-file "$WORK/release_notes.md" --prerelease=true
  fi
else
  if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    run_timeout 600 gh release upload "$TAG" "${ARGS[@]}" --repo "$REPO" --clobber
    run_timeout 60 gh release edit "$TAG" --repo "$REPO" --title "阅伴 ${TAG} — ${TITLE}" --notes-file "$WORK/release_notes.md" --prerelease=false --latest=true
  else
    run_timeout 600 gh release create "$TAG" "${ARGS[@]}" --repo "$REPO" --title "阅伴 ${TAG} — ${TITLE}" --notes-file "$WORK/release_notes.md" --latest=true
  fi
fi

gh release view "$TAG" --repo "$REPO" --json url,assets
