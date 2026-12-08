#!/usr/bin/env bash
# Start the release serverrs binary behind a local nginx TLS reverse proxy.
#
# Usage:
#   scripts/server-ssl.sh start [--demo]
#   scripts/server-ssl.sh stop
#   scripts/server-ssl.sh restart
#   scripts/server-ssl.sh status
#
# Requirements: nginx and openssl on PATH.
#
# The Rust server binds to loopback only (127.0.0.1:$SERVER_PORT) and nginx
# exposes it as https://<host>:$TLS_PORT with a generated self-signed cert.
# Browsers only allow audio capture/microphone APIs in a secure context, which
# is why the proxy exists.
#
# Environment:
#   SERVER_PORT   loopback HTTP port for serverrs (default 3100)
#   TLS_PORT      HTTPS listen port (default 8443)
#   TLS_CN        certificate common name (default no-sdr.local)
#   TLS_SAN_IP    extra IP for the certificate SAN (default: first host IPv4)
#   TLS_REGENERATE=1  regenerate the self-signed certificate
#   HOST/PORT/STATIC_DIR/CONFIG_PATH/LOG_LEVEL/NODE_SDR_DEMO are forwarded to
#   scripts/server.sh, though HOST is forced to 127.0.0.1 for the proxy.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_SCRIPT="$ROOT/scripts/server.sh"
RUN_DIR="$ROOT/serverrs/target/nginx"
TLS_DIR="$RUN_DIR/tls"
NGINX_CONF="$RUN_DIR/nginx.conf"
NGINX_ACCESS_LOG="$RUN_DIR/access.log"
NGINX_ERROR_LOG="$RUN_DIR/error.log"
NGINX_PID_FILE="$RUN_DIR/nginx.pid"

SERVER_PORT="${SERVER_PORT:-3100}"
TLS_PORT="${TLS_PORT:-8443}"

usage() {
  echo "usage: $0 {start|stop|restart|status}" >&2
  exit 2
}

nginx_running() {
  [[ -f "$NGINX_PID_FILE" ]] || return 1
  local pid
  pid="$(cat "$NGINX_PID_FILE" 2>/dev/null || true)"
  [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null
}

require_tools() {
  command -v nginx >/dev/null 2>&1 || { echo "nginx not found on PATH" >&2; exit 1; }
  command -v openssl >/dev/null 2>&1 || { echo "openssl not found on PATH" >&2; exit 1; }
}

write_config() {
  mkdir -p "$RUN_DIR" "$TLS_DIR"

  local san_ip="${TLS_SAN_IP:-}"
  if [[ -z "$san_ip" ]]; then
    san_ip="$(hostname -I 2>/dev/null | awk '{print $1}')"
  fi
  local san="DNS:localhost,IP:127.0.0.1"
  [[ -n "$san_ip" ]] && san="$san,IP:$san_ip"

  if [[ ! -s "$TLS_DIR/cert.pem" || ! -s "$TLS_DIR/key.pem" || "${TLS_REGENERATE:-0}" == "1" ]]; then
    echo "generating self-signed certificate (CN ${TLS_CN:-no-sdr.local}, SAN $san)"
    openssl req -x509 -nodes -newkey rsa:2048 -sha256 -days 825 \
      -keyout "$TLS_DIR/key.pem" \
      -out "$TLS_DIR/cert.pem" \
      -subj "/CN=${TLS_CN:-no-sdr.local}" \
      -addext "subjectAltName=$san" >/dev/null 2>&1
    chmod 600 "$TLS_DIR/key.pem"
  fi

  cat >"$NGINX_CONF" <<EOF
worker_processes 1;
daemon off;
pid $NGINX_PID_FILE;
error_log $NGINX_ERROR_LOG warn;

events {
  worker_connections 1024;
}

http {
  access_log $NGINX_ACCESS_LOG;
  map \$http_upgrade \$connection_upgrade {
    default upgrade;
    ''      close;
  }

  server {
    listen $TLS_PORT ssl;
    server_name _;

    ssl_certificate     $TLS_DIR/cert.pem;
    ssl_certificate_key $TLS_DIR/key.pem;
    ssl_protocols       TLSv1.2 TLSv1.3;
    ssl_session_cache   shared:SSL:10m;

    location / {
      proxy_pass http://127.0.0.1:$SERVER_PORT;
      proxy_http_version 1.1;
      proxy_set_header Upgrade \$http_upgrade;
      proxy_set_header Connection \$connection_upgrade;
      proxy_set_header Host \$host;
      proxy_set_header X-Forwarded-Proto https;
      proxy_set_header X-Forwarded-For \$proxy_add_x_forwarded_for;
      proxy_read_timeout 86400;
      proxy_send_timeout 86400;
      proxy_buffering off;
    }
  }
}
EOF
}

start_nginx() {
  if nginx_running; then
    echo "nginx already running (PID $(cat "$NGINX_PID_FILE"))"
    return 0
  fi

  rm -f "$NGINX_PID_FILE"
  nohup nginx -c "$NGINX_CONF" -p "$RUN_DIR/" >>"$NGINX_ERROR_LOG" 2>&1 &
  local pid=$!

  sleep 0.5
  if kill -0 "$pid" 2>/dev/null; then
    echo "nginx started (PID $pid)"
    echo "https: https://$(hostname -I 2>/dev/null | awk '{print $1}'):$TLS_PORT"
    echo "log:  $NGINX_ERROR_LOG"
  else
    rm -f "$NGINX_PID_FILE"
    echo "nginx failed to start; see $NGINX_ERROR_LOG" >&2
    tail -n 20 "$NGINX_ERROR_LOG" >&2 || true
    exit 1
  fi
}

stop_nginx() {
  if ! nginx_running; then
    rm -f "$NGINX_PID_FILE"
    echo "nginx is not running"
    return 0
  fi

  local pid
  pid="$(cat "$NGINX_PID_FILE")"
  if ! ps -p "$pid" -o args= 2>/dev/null | grep -q 'nginx'; then
    rm -f "$NGINX_PID_FILE"
    echo "PID $pid is not nginx; removed stale pid file"
    return 0
  fi

  kill -QUIT "$pid" 2>/dev/null || true
  for _ in $(seq 1 50); do
    if ! kill -0 "$pid" 2>/dev/null; then
      rm -f "$NGINX_PID_FILE"
      echo "nginx stopped (PID $pid)"
      return 0
    fi
    sleep 0.1
  done

  kill -9 "$pid" 2>/dev/null || true
  rm -f "$NGINX_PID_FILE"
  echo "nginx killed (PID $pid)"
}

start() {
  require_tools
  write_config

  # Loopback only; the LAN-facing endpoint is nginx.
  HOST=127.0.0.1 PORT="$SERVER_PORT" "$SERVER_SCRIPT" start "$@"
  if ! start_nginx; then
    "$SERVER_SCRIPT" stop || true
    exit 1
  fi
}

stop() {
  stop_nginx
  "$SERVER_SCRIPT" stop
}

status() {
  "$SERVER_SCRIPT" status || true
  if nginx_running; then
    echo "nginx running (PID $(cat "$NGINX_PID_FILE"))"
    echo "https: https://$(hostname -I 2>/dev/null | awk '{print $1}'):$TLS_PORT"
  else
    echo "nginx is not running"
  fi
}

case "${1:-}" in
  start)
    shift || true
    start "$@"
    ;;
  stop) stop ;;
  restart) stop; start ;;
  status) status ;;
  *) usage ;;
esac
