#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

echo "Building benchmark runner..."
cargo build --bin bench

echo ""
./target/debug/bench

if [ -x ./target/debug/dbmng ]; then
  echo "=== Desktop Binary Idle Memory & CPU (debug build) ==="
  ./target/debug/dbmng >/dev/null 2>&1 &
  PID=$!
  sleep 2
  ps -o pid,rss,vsz,%cpu,comm -p "$PID" || true
  kill -TERM "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
fi
