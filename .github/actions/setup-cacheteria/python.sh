#!/usr/bin/env bash
set -euo pipefail
# Windows runners may expose only python.exe, not python3.
if python3 -c 'import sys' >/dev/null 2>&1; then
  exec python3 -B "$@"
fi
exec python -B "$@"
