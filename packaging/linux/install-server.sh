#!/bin/sh
set -eu
command -v python3 >/dev/null 2>&1 || { printf '%s\n' '安装工作台需要 Python 3.8 或更高版本。' >&2; exit 1; }
exec python3 "$(dirname -- "$0")/install_server.py" "$@"
