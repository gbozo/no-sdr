#!/usr/bin/env bash
# Start/stop the release serverrs binary in the background.
#
# Usage:
#   scripts/server.sh start [--demo]
#   scripts/server.sh stop
#   scripts/server.sh restart
#   scripts/server.sh status
#
# Environment overrides (same names the server already accepts):
#   HOST, PORT, STATIC_DIR, CONFIG_PATH, LOG_LEVEL, NODE_SDR_DEMO
#
# Defaults match `npm run start`: config/config.yaml and client/dist, with the
# bind host/port coming from the YAML unless HOST/PORT are set.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_DIR="$ROOT/serverrs"
BIN="$SERVER_DIR/target/release/serverrs"
RUN_DIR="$SERVER_DIR/target"
PID_FILE="$RUN_DIR/server.pid"
LOG_FILE="$RUN_DIR/server.log"

usage() {
  echo "usage: $0 {start|stop|restart|status}" >&2
  exit 2
}

is_running() {
  [[ -f "$PID_FILE" ]] || return 1
  local pid
  pid="$(cat "$PID_FILE" 2>/dev/null || true)"
  [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null
}

start() {
  if is_running; then
    echo "server already running (PID $(cat "$PID_FILE"))"
    return 0
  fi

  rm -f "$PID_FILE"
  if [[ ! -x "$BIN" ]]; then
    echo "release binary not found: $BIN" >&2
    echo "build it first with: npm run build:rust" >&2
    exit 1
  fi

  mkdir -p "$RUN_DIR"

  (
    cd "$SERVER_DIR"
    export STATIC_DIR="${STATIC_DIR:-../client/dist}"
    export CONFIG_PATH="${CONFIG_PATH:-../config/config.yaml}"
    [[ -n "${HOST:-}" ]] && export HOST
    [[ -n "${PORT:-}" ]] && export PORT
    [[ -n "${LOG_LEVEL:-}" ]] && export LOG_LEVEL
    [[ -n "${NODE_SDR_DEMO:-}" ]] && export NODE_SDR_DEMO
    exec nohup "$BIN"
  ) >>"$LOG_FILE" 2>&1 &

  local pid=$!
  echo "$pid" >"$PID_FILE"

  # Give it a moment to bind/fail so the command is useful in scripts.
  sleep 0.6
  if kill -0 "$pid" 2>/dev/null; then
    echo "server started (PID $pid)"
    echo "log: $LOG_FILE"
  else
    rm -f "$PID_FILE"
    echo "server failed to start; see $LOG_FILE" >&2
    exit 1
  fi
}

stop() {
  if ! is_running; then
    rm -f "$PID_FILE"
    echo "server is not running"
    return 0
  fi

  local pid
  pid="$(cat "$PID_FILE")"
  # Guard against a recycled PID.
  if ! ps -p "$pid" -o args= 2>/dev/null | grep -q 'serverrs'; then
    rm -f "$PID_FILE"
    echo "PID $pid is not serverrs; removed stale pid file"
    return 0
  fi

  kill "$pid" 2>/dev/null || true
  for _ in $(seq 1 50); do
    if ! kill -0 "$pid" 2>/dev/null; then
      rm -f "$PID_FILE"
      echo "server stopped (PID $pid)"
      return 0
    fi
    sleep 0.1
  done

  echo "server did not exit after SIGTERM; sending SIGKILL" >&2
  kill -9 "$pid" 2>/dev/null || true
  rm -f "$PID_FILE"
  echo "server killed (PID $pid)"
}

status() {
  if is_running; then
    local pid
    pid="$(cat "$PID_FILE")"
    echo "server running (PID $pid)"
    echo "log: $LOG_FILE"
    return 0
  fi
  echo "server is not running"
  return 1
}

case "${1:-}" in
  start)
    shift || true
    if [[ "${1:-}" == "--demo" ]]; then
      export NODE_SDR_DEMO=1
    fi
    start
    ;;
  stop) stop ;;
  restart) stop; start ;;
  status) status ;;
  *) usage ;;
esac
