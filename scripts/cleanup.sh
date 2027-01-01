#!/bin/sh
# RPKG stop hook: also invoked after a plugin crash, so clean up everything.
set -eu
SCRIPT_DIR="${0%/*}"
if [ "${SCRIPT_DIR}" = "$0" ]; then SCRIPT_DIR="."; fi
exec sh "${SCRIPT_DIR}/net_down.sh"
