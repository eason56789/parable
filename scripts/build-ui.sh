#!/usr/bin/env bash
# Build the Rust/WASM frontend (crates/ui) into web/pkg/app.js + web/pkg/app_bg.wasm.
# Requires: rustup target add wasm32-unknown-unknown; wasm-bindgen 0.2.130 on PATH.
#
# 构建画像：--profile ui-release（根 Cargo.toml，体积优先：opt-level=z、LTO、
# codegen-units=1、panic=abort、strip）。产物在
#   $TARGET/wasm32-unknown-unknown/ui-release/parable_ui.wasm
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
TARGET="${CARGO_TARGET_DIR:-target-ui}"
JOBS="${JOBS:-1}"

echo "[1/3] cargo build (wasm32-unknown-unknown, ui-release)"
cargo build -p parable-ui --target wasm32-unknown-unknown --profile ui-release \
  -j"$JOBS" --target-dir "$TARGET"

mkdir -p web/pkg
WASM_IN="$TARGET/wasm32-unknown-unknown/ui-release/parable_ui.wasm"

echo "[2/3] wasm-bindgen (strip name/producers sections)"
wasm-bindgen --target web --no-typescript \
  --remove-name-section --remove-producers-section \
  --out-dir web/pkg --out-name app "$WASM_IN"

# [3/3] 可选 wasm-opt：检测到可用二进制才执行；优化产物必须通过 WebAssembly.validate
# 且严格小于原产物，否则保留 wasm-bindgen 原始输出。
WASM_OPT="${WASM_OPT:-}"
if [ -z "$WASM_OPT" ] && command -v wasm-opt >/dev/null 2>&1; then
  WASM_OPT="wasm-opt"
fi
if [ -z "$WASM_OPT" ]; then
  for cand in \
    /d/tools/flutter/bin/cache/dart-sdk/bin/utils/wasm-opt.exe \
    "D:/tools/flutter/bin/cache/dart-sdk/bin/utils/wasm-opt.exe"; do
    if [ -f "$cand" ]; then WASM_OPT="$cand"; break; fi
  done
fi

NODE_BIN="${NODE_BIN:-}"
if [ -z "$NODE_BIN" ] && command -v node >/dev/null 2>&1; then
  NODE_BIN="node"
fi

# 实测：-Oz/-O2 原始体积更小但 gzip/brotli 反而变大（代码重排损失压缩率）；
# -O1 原始体积、gzip 均略降，br 基本持平，故默认 -O1，可用 WASM_OPT_LEVEL 覆盖。
# 注意：strip=true 会移除 target_features 段，wasm-opt 默认按 MVP 校验会拒绝
# memory.copy / trunc_sat 等指令，必须显式打开对应特性开关。
WASM_OPT_LEVEL="${WASM_OPT_LEVEL:--O1}"
WASM_OPT_FEATURES="--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types --enable-mutable-globals"

if [ -n "${WASM_OPT:-}" ] && "$WASM_OPT" --version >/dev/null 2>&1; then
  OUT="web/pkg/app_bg.wasm"
  TMP="web/pkg/app_bg.opt.wasm"
  echo "[3/3] wasm-opt detected: $WASM_OPT ($("$WASM_OPT" --version)) $WASM_OPT_LEVEL"
  if "$WASM_OPT" $WASM_OPT_FEATURES "$WASM_OPT_LEVEL" --strip-debug -o "$TMP" "$OUT"; then
    keep_opt=1
    if [ -n "${NODE_BIN:-}" ]; then
      if ! "$NODE_BIN" -e 'const fs=require("fs");const b=fs.readFileSync(process.argv[1]);if(!WebAssembly.validate(b))process.exit(1);' "$TMP"; then
        echo "  wasm-opt 产物校验失败（WebAssembly.validate=false），保留原始产物"
        keep_opt=0
      fi
    fi
    if [ "$keep_opt" -eq 1 ]; then
      SZ_OLD=$(stat -c%s "$OUT")
      SZ_NEW=$(stat -c%s "$TMP")
      if [ "$SZ_NEW" -lt "$SZ_OLD" ]; then
        mv -f "$TMP" "$OUT"
        echo "  wasm-opt $WASM_OPT_LEVEL: ${SZ_OLD} -> ${SZ_NEW} bytes"
      else
        rm -f "$TMP"
        echo "  wasm-opt 产物未更小（${SZ_NEW} >= ${SZ_OLD}），保留原始产物"
      fi
    else
      rm -f "$TMP"
    fi
  else
    echo "  wasm-opt 执行失败，保留原始产物"
  fi
else
  echo "[3/3] wasm-opt 未检测到，跳过"
fi

ls -la web/pkg
