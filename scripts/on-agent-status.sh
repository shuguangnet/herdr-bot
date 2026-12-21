#!/usr/bin/env sh
set -eu

ROOT="${HERDR_PLUGIN_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
HOST="${HERDER_BOT_HOST:-127.0.0.1}"
PORT="${HERDER_BOT_PORT:-3789}"
URL="${HERDER_BOT_URL:-http://${HOST}:${PORT}}"

if [ -x "${ROOT}/target/release/herder-bot" ]; then
  BIN="${ROOT}/target/release/herder-bot"
elif [ -x "${ROOT}/target/debug/herder-bot" ]; then
  BIN="${ROOT}/target/debug/herder-bot"
else
  BIN="herder-bot"
fi

# 将 Herdr 注入的 HERDR_PLUGIN_EVENT / HERDR_PLUGIN_EVENT_JSON / HERDR_PANE_ID 立即转发给本地 API
exec "${BIN}" notify-event --url "${URL}"
