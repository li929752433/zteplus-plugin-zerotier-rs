#!/bin/sh
# ZTEPlus net_up hook for ZeroTier.
# Only touches the zt* interface and ZTEPLUS_PLUG_ZEROTIER_* chains; never
# mutates global ip_forward (stock firmware keeps it 0 for FFE offload).
set -eu

LAN_BR="${RPKG_LAN_BRIDGE:-br0}"
RUNTIME_DIR="${RPKG_RUNTIME_DIR:-/tmp/zteplus-zerotier}"
NET_ENV="${RUNTIME_DIR}/net.env"

case "$LAN_BR" in
  .|..|all|default|-*|*[!a-zA-Z0-9_.-]*|????????????????*)
    echo "zerotier net_up: invalid RPKG_LAN_BRIDGE" >&2
    exit 1
    ;;
esac

DEV=""
LAN_CIDR=""
LAN_MASQ="0"
LAN_ACCESS_MASQ="0"
ZT_CIDRS=""
POLICY="1"

read_env() {
  DEV="${RPKG_ZEROTIER_DEV:-}"
  LAN_CIDR=""
  LAN_MASQ="0"
  LAN_ACCESS_MASQ="0"
  ZT_CIDRS=""
  POLICY="1"
  if [ -f "$NET_ENV" ] && [ ! -L "$NET_ENV" ]; then
    while IFS='=' read -r k v; do
      case "$k" in
        DEV) DEV="$v" ;;
        LAN_CIDR) LAN_CIDR="$v" ;;
        LAN_MASQ) LAN_MASQ="$v" ;;
        LAN_ACCESS_MASQ) LAN_ACCESS_MASQ="$v" ;;
        ZT_CIDRS) ZT_CIDRS="$v" ;;
        POLICY) POLICY="$v" ;;
      esac
    done < "$NET_ENV"
  fi
}

detect_dev() {
  for p in /sys/class/net/zt*; do
    [ -e "$p" ] || continue
    printf '%s\n' "${p##*/}"
    return 0
  done
  return 1
}

# The zt device is created by zerotier-one after a network is authorized and
# configured, so wait briefly; the controller re-runs this hook once up.
read_env
i=0
while [ -z "$DEV" ] && [ "$i" -lt 6 ]; do
  if d="$(detect_dev 2>/dev/null)"; then DEV="$d"; break; fi
  sleep 1
  i=$((i + 1))
  read_env
done
if [ -z "$DEV" ]; then
  echo "zerotier net_up: zt interface not present yet; forwarding rules deferred" >&2
  exit 0
fi

case "$DEV" in
  zt*) ;;
  *) echo "zerotier net_up: refusing non-zt interface '${DEV}'" >&2; exit 0 ;;
esac
case "$DEV" in
  .|..|all|default|-*|*[!a-zA-Z0-9_.-]*|????????????????*)
    echo "zerotier net_up: invalid interface name '${DEV}'" >&2
    exit 1
    ;;
esac
if [ ! -e "/sys/class/net/${DEV}" ]; then
  echo "zerotier net_up: ${DEV} is not present; skipping" >&2
  exit 0
fi

# Per-interface forwarding / rp_filter only.
if [ -w "/proc/sys/net/ipv4/conf/${DEV}/forwarding" ]; then
  echo 1 > "/proc/sys/net/ipv4/conf/${DEV}/forwarding"
fi
if [ -w "/proc/sys/net/ipv4/conf/${DEV}/rp_filter" ]; then
  echo 0 > "/proc/sys/net/ipv4/conf/${DEV}/rp_filter"
fi

SCRIPT_DIR="${0%/*}"
if [ "${SCRIPT_DIR}" = "$0" ]; then SCRIPT_DIR="."; fi

if [ -f "${SCRIPT_DIR}/br0_fwd.sh" ]; then
  sh "${SCRIPT_DIR}/br0_fwd.sh" zerotier up || echo "zerotier net_up: br0_fwd up failed" >&2
fi

if ! command -v iptables >/dev/null 2>&1; then
  echo "zerotier net_up: iptables not found, skipping firewall rules" >&2
  exit 0
fi

# Legacy iptables 1.4.13 compatible: no -w, use -m state (not conntrack).
IN_CHAIN="ZTEPLUS_PLUG_ZEROTIER_IN"
FWD_CHAIN="ZTEPLUS_PLUG_ZEROTIER_FWD"
NAT_CHAIN="ZTEPLUS_PLUG_ZEROTIER_NAT"

# INPUT: ZeroTier peers may reach router services (e.g. LAN web UI, DNS).
iptables -t filter -N "${IN_CHAIN}" 2>/dev/null || true
iptables -t filter -F "${IN_CHAIN}"
iptables -t filter -A "${IN_CHAIN}" -i "${DEV}" -j ACCEPT
while iptables -t filter -D INPUT -i "zt+" -j "${IN_CHAIN}" 2>/dev/null; do :; done
iptables -t filter -I INPUT 1 -i "zt+" -j "${IN_CHAIN}"

# FORWARD: zt <-> LAN bridge and router-originated flows.
iptables -t filter -N "${FWD_CHAIN}" 2>/dev/null || true
iptables -t filter -F "${FWD_CHAIN}"
iptables -t filter -A "${FWD_CHAIN}" -i "${DEV}" -o "${LAN_BR}" -j ACCEPT
iptables -t filter -A "${FWD_CHAIN}" -i "${LAN_BR}" -o "${DEV}" -j ACCEPT
iptables -t filter -A "${FWD_CHAIN}" -i "${DEV}" -j ACCEPT
iptables -t filter -A "${FWD_CHAIN}" -o "${DEV}" -m state --state RELATED,ESTABLISHED -j ACCEPT
while iptables -t filter -D FORWARD -j "${FWD_CHAIN}" 2>/dev/null; do :; done
iptables -t filter -I FORWARD 1 -j "${FWD_CHAIN}"

# NAT: optional source NAT for LAN-sourced traffic leaving through zt*.
iptables -t nat -N "${NAT_CHAIN}" 2>/dev/null || true
iptables -t nat -F "${NAT_CHAIN}"
if [ "${LAN_MASQ}" = "1" ] && [ -n "${LAN_CIDR}" ]; then
  case "${LAN_CIDR}" in
    *[!0-9./]*) : ;;
    *) iptables -t nat -A "${NAT_CHAIN}" -s "${LAN_CIDR}" -o "${DEV}" -j MASQUERADE 2>/dev/null || true ;;
  esac
fi
# OpenWrt "masquerade on the ZeroTier/LAN zone" equivalent: SNAT zt peer
# traffic heading to the LAN bridge, so LAN devices always reply via the router
# (even if their own gateway/firewall would reject the remote zt source).
# Scoped to the zt subnets and the LAN bridge only, so no other forwarded or
# router-originated traffic is affected.
if [ "${LAN_ACCESS_MASQ}" = "1" ] && [ -n "${ZT_CIDRS}" ]; then
  for cidr in $(printf '%s' "${ZT_CIDRS}" | tr ',' ' '); do
    case "${cidr}" in
      [0-9]*.[0-9]*.[0-9]*.[0-9]*/[0-9]|[0-9]*.[0-9]*.[0-9]*.[0-9]*/[0-9][0-9]) ;;
      *) continue ;;
    esac
    case "${cidr}" in
      *[!0-9./]*) continue ;;
    esac
    iptables -t nat -A "${NAT_CHAIN}" -s "${cidr}" -o "${LAN_BR}" -j MASQUERADE 2>/dev/null || true
  done
fi
while iptables -t nat -D POSTROUTING -j "${NAT_CHAIN}" 2>/dev/null; do :; done
iptables -t nat -I POSTROUTING 1 -j "${NAT_CHAIN}"

# Policy routing so LAN devices can reach peer networks despite stock
# dual-WAN fwmark rules (see policy_sync.sh).
if [ -f "${SCRIPT_DIR}/policy_sync.sh" ]; then
  if [ "${POLICY}" = "1" ]; then
    sh "${SCRIPT_DIR}/policy_sync.sh" || echo "zerotier net_up: policy_sync failed" >&2
  else
    sh "${SCRIPT_DIR}/policy_sync.sh" clean || true
  fi
fi

echo "zerotier net_up: applied on ${DEV} (lan_masq=${LAN_MASQ} lan_access_masq=${LAN_ACCESS_MASQ} zt_cidrs=${ZT_CIDRS} policy=${POLICY})"
