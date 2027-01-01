#!/bin/sh
# Policy routing for LAN -> ZeroTier peer networks.
#
# Why: ZTE dual-WAN load balancing marks LAN-sourced packets (fwmark, rules
# 50/51) into tables that only contain WAN default routes. Those rules run
# before the main table, so LAN clients cannot reach networks routed via the
# zt interface even though the router itself can. We mirror the routes that
# currently live on zt* into a dedicated table (default 92) and look it up
# for br0 traffic with pref 41, before the stock fwmark rules. Table misses
# fall through to stock routing, so normal WAN traffic keeps FFE offload.
#
# Usage: policy_sync.sh [sync|clean]
# 41/92 are reserved for this plugin (EasyTier uses 40/91).
set -eu

LAN_BR="${RPKG_LAN_BRIDGE:-br0}"
RUNTIME_DIR="${RPKG_RUNTIME_DIR:-/tmp/zteplus-zerotier}"
NET_ENV="${RUNTIME_DIR}/net.env"
TABLE="${RPKG_ZEROTIER_POLICY_TABLE:-92}"
PREF="${RPKG_ZEROTIER_POLICY_PREF:-41}"

DEV=""
if [ -f "$NET_ENV" ] && [ ! -L "$NET_ENV" ]; then
  while IFS='=' read -r k v; do
    case "$k" in
      DEV) DEV="$v" ;;
    esac
  done < "$NET_ENV"
fi
if [ -z "$DEV" ]; then
  for p in /sys/class/net/zt*; do
    [ -e "$p" ] || continue
    DEV="${p##*/}"
    break
  done
fi

case "$LAN_BR" in
  .|..|all|default|-*|*[!a-zA-Z0-9_.-]*|????????????????*)
    echo "policy_sync: invalid RPKG_LAN_BRIDGE" >&2
    exit 1
    ;;
esac
case "$DEV" in
  ""|zt*) ;;
  *) echo "policy_sync: refusing non-zt interface '${DEV}'" >&2; exit 0 ;;
esac
case "$DEV" in
  .|..|all|default|-*|*[!a-zA-Z0-9_.-]*|????????????????*)
    echo "policy_sync: invalid interface name" >&2
    exit 1
    ;;
esac
case "$TABLE" in ''|*[!0-9]*) echo "policy_sync: invalid policy table" >&2; exit 1 ;; esac
case "$PREF" in ''|*[!0-9]*) echo "policy_sync: invalid policy preference" >&2; exit 1 ;; esac

ACTION="${1:-sync}"
if ! command -v ip >/dev/null 2>&1; then
  exit 0
fi

remove_rule() {
  while ip rule del pref "$PREF" 2>/dev/null; do :; done
}

clean_table() {
  ip route show table "$TABLE" 2>/dev/null | while read -r dst rest; do
    [ -n "$dst" ] || continue
    ip route del "$dst" table "$TABLE" 2>/dev/null || true
  done
}

if [ "$ACTION" = "clean" ]; then
  remove_rule
  clean_table
  exit 0
fi

if [ -z "$DEV" ] || [ ! -e "/sys/class/net/${DEV}" ]; then
  # No interface: drop anything published earlier so LAN traffic is not
  # black-holed towards a non-existent device.
  remove_rule
  clean_table
  exit 0
fi

CUR="$(ip route show dev "$DEV" 2>/dev/null | while read -r dst rest; do
  case "$dst" in
    default) ;;
    */*) printf '%s\n' "$dst" ;;
  esac
done)"

printf '%s\n' "$CUR" | while read -r dst; do
  [ -n "$dst" ] || continue
  ip route replace "$dst" dev "$DEV" table "$TABLE" 2>/dev/null || true
done

ip route show table "$TABLE" 2>/dev/null | while read -r dst rest; do
  [ -n "$dst" ] || continue
  # busybox 1.17 grep has no -x; CUR entries are single CIDR tokens.
  if ! printf '%s\n' "$CUR" | grep -Fq -e "$dst"; then
    ip route del "$dst" table "$TABLE" 2>/dev/null || true
  fi
done

if ! ip rule show 2>/dev/null | grep -q "iif ${LAN_BR} lookup ${TABLE}"; then
  remove_rule
  ip rule add pref "$PREF" iif "$LAN_BR" lookup "$TABLE"
fi
exit 0
