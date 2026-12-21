#!/usr/bin/env sh
set -eu

ROOT="${HERDR_PLUGIN_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
HOST="${HERDER_BOT_HOST:-127.0.0.1}"
PORT="${HERDER_BOT_PORT:-3789}"
URL="${HERDER_BOT_URL:-http://${HOST}:${PORT}}"

# 确保后台守护服务已就绪
sh "${ROOT}/scripts/plugin-startup.sh" || true

if command -v curl >/dev/null 2>&1; then
  i=0
  while [ "$i" -lt 20 ]; do
    if curl -fsS --max-time 1 "${URL}/api/health" >/dev/null 2>&1; then
      break
    fi
    sleep 0.2
    i=$((i + 1))
  done
fi

if [ -x "${ROOT}/target/release/herder-bot" ]; then
  BIN="${ROOT}/target/release/herder-bot"
elif [ -x "${ROOT}/target/debug/herder-bot" ]; then
  BIN="${ROOT}/target/debug/herder-bot"
else
  BIN="herder-bot"
fi

exec "${BIN}" tui --url "${URL}"
