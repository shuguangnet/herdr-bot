#!/usr/bin/env sh
set -eu

ROOT="${HERDR_PLUGIN_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
HOST="${HERDER_BOT_HOST:-127.0.0.1}"
PORT="${HERDER_BOT_PORT:-3789}"
URL="${HERDER_BOT_URL:-http://${HOST}:${PORT}}"

sh "${ROOT}/scripts/plugin-startup.sh" || true

# macOS 优先以独立无地址栏桌面窗打开，模拟原生微信 PC 客户端体验
if [ "$(uname -s)" = "Darwin" ]; then
  if [ -d "/Applications/Google Chrome.app" ]; then
    open -na "Google Chrome" --args "--app=${URL}"
    exit 0
  elif [ -d "/Applications/Microsoft Edge.app" ]; then
    open -na "Microsoft Edge" --args "--app=${URL}"
    exit 0
  else
    open "${URL}"
    exit 0
  fi
fi

if command -v xdg-open >/dev/null 2>&1; then
  xdg-open "${URL}" >/dev/null 2>&1 &
fi
