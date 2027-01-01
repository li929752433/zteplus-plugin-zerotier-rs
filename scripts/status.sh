#!/bin/sh
set -eu
RUNTIME_DIR="${RPKG_RUNTIME_DIR:-/tmp/zteplus-zerotier}"
if [ -f "${RUNTIME_DIR}/status.txt" ]; then
  cat "${RUNTIME_DIR}/status.txt"
else
  echo "ZeroTier 尚未产出状态（插件可能未启动或控制器尚未完成首次同步）"
fi
