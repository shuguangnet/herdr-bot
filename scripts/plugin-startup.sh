#!/usr/bin/env sh
set -eu

ROOT="${HERDR_PLUGIN_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
HOST="${HERDER_BOT_HOST:-127.0.0.1}"
PORT="${HERDER_BOT_PORT:-3789}"
URL="${HERDER_BOT_URL:-http://${HOST}:${PORT}}"

resolve_bin() {
  if [ -x "${ROOT}/target/release/herder-bot" ]; then
    printf '%s' "${ROOT}/target/release/herder-bot"
  elif [ -x "${ROOT}/target/debug/herder-bot" ]; then
    printf '%s' "${ROOT}/target/debug/herder-bot"
  elif command -v herder-bot >/dev/null 2>&1; then
    command -v herder-bot
  else
    return 1
  fi
}

BIN="$(resolve_bin || true)"
if [ -z "${BIN}" ]; then
  echo "herder-bot binary not found under ${ROOT}/target/release/herder-bot; run cargo build --release" >&2
  exit 1
fi

STATE_DIR="${HERDR_PLUGIN_STATE_DIR:-${ROOT}/.herder-bot}"
mkdir -p "${STATE_DIR}"
PID_FILE="${STATE_DIR}/herder-bot.pid"
LOG_FILE="${STATE_DIR}/herder-bot.log"

if [ "${1:-}" = "--restart" ] && [ -f "${PID_FILE}" ]; then
  OLD_PID="$(cat "${PID_FILE}" 2>/dev/null || true)"
  if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
    kill "${OLD_PID}" 2>/dev/null || true
    sleep 0.4
  fi
  rm -f "${PID_FILE}"
fi

# 已运行则幂等返回
if command -v curl >/dev/null 2>&1 && curl -fsS --max-time 1 "${URL}/api/health" >/dev/null 2>&1; then
  exit 0
fi

CFG_PATH="${HERDER_BOT_CONFIG:-${ROOT}/herder-bot.toml}"
nohup "${BIN}" --config "${CFG_PATH}" --host "${HOST}" --port "${PORT}" --data-dir "${STATE_DIR}" \
  >>"${LOG_FILE}" 2>&1 </dev/null &
echo $! > "${PID_FILE}"
