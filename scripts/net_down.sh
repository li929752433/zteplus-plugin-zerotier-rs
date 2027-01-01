#!/bin/sh
# ZTEPlus net_down hook for ZeroTier. Idempotent; safe on a fresh boot.
set -eu

IN_CHAIN="ZTEPLUS_PLUG_ZEROTIER_IN"
FWD_CHAIN="ZTEPLUS_PLUG_ZEROTIER_FWD"
NAT_CHAIN="ZTEPLUS_PLUG_ZEROTIER_NAT"

if command -v iptables >/dev/null 2>&1; then
  while iptables -t filter -D INPUT -i "zt+" -j "${IN_CHAIN}" 2>/dev/null; do :; done
  iptables -t filter -F "${IN_CHAIN}" 2>/dev/null || true
  iptables -t filter -X "${IN_CHAIN}" 2>/dev/null || true

  while iptables -t filter -D FORWARD -j "${FWD_CHAIN}" 2>/dev/null; do :; done
  iptables -t filter -F "${FWD_CHAIN}" 2>/dev/null || true
  iptables -t filter -X "${FWD_CHAIN}" 2>/dev/null || true

  while iptables -t nat -D POSTROUTING -j "${NAT_CHAIN}" 2>/dev/null; do :; done
  iptables -t nat -F "${NAT_CHAIN}" 2>/dev/null || true
  iptables -t nat -X "${NAT_CHAIN}" 2>/dev/null || true
fi

SCRIPT_DIR="${0%/*}"
if [ "${SCRIPT_DIR}" = "$0" ]; then SCRIPT_DIR="."; fi

if [ -f "${SCRIPT_DIR}/policy_sync.sh" ]; then
  sh "${SCRIPT_DIR}/policy_sync.sh" clean || true
fi
if [ -f "${SCRIPT_DIR}/br0_fwd.sh" ]; then
  sh "${SCRIPT_DIR}/br0_fwd.sh" zerotier down || true
fi
