#!/usr/bin/env bash
# Shared helpers for the ambar test stand. Source this file.
set -euo pipefail

# NODES is a space-separated list from the environment, default three nodes:
#   NODES="dv-1 dv-2 dv-3 dv-4" stand/up.sh
# The first three nodes are k3s servers, the rest are agents (stand/k3s.sh).
# A bash array cannot be exported: the list is also passed to child scripts
# through AMBAR_NODES. The check keeps a repeated `source` from reading an
# array as a string.
if [[ "$(declare -p NODES 2>/dev/null)" != "declare -a"* ]]; then
    read -r -a NODES <<<"${NODES:-${AMBAR_NODES:-dv-1 dv-2 dv-3}}"
fi
export AMBAR_NODES="${NODES[*]}"
KVER="${KVER:-6.12.116+deb13-arm64}"
# Interface of the network shared between the VMs.
NET_IF="${NET_IF:-eth0}"

# k3s_role <index in NODES>: the k3s role of a node. The first node starts the
# cluster (init), the second and third join as servers (etcd keeps three
# members), the rest are agents. The role is derived from the index, so no
# script needs a slice of NODES that can be empty (an empty array under
# `set -u` is an error in bash 3.2, the /bin/bash of macOS).
k3s_role() {
    case "$1" in
        0) echo init ;;
        1|2) echo server ;;
        *) echo agent ;;
    esac
}

# vm <node> <command...>: run a command as root inside the VM.
vm() {
    local node="$1"; shift
    limactl shell --workdir / "$node" sudo bash -c "$*"
}

# vm_put <node> <path>: write stdin to a root-owned file inside the VM.
vm_put() {
    limactl shell --workdir / "$1" sudo tee "$2" >/dev/null
}

# vm_ip <node>: IPv4 address on the shared network.
vm_ip() {
    local ip
    ip="$(limactl shell --workdir / "$1" ip -4 -o addr show dev "$NET_IF" \
        | awk '{print $4}' | cut -d/ -f1 | head -n1)"
    # The address is interpolated into shell command strings by callers:
    # accept nothing but a dotted quad.
    if [[ ! "$ip" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]]; then
        echo "vm_ip: $1 has no IPv4 address on $NET_IF (got '$ip')" >&2
        return 1
    fi
    printf '%s\n' "$ip"
}

# vm_host <node>: hostname as DRBD sees it.
vm_host() {
    limactl shell --workdir / "$1" uname -n
}

# kc_node: first node of NODES that Lima reports as Running and whose
# Kubernetes API answers. stdin is closed for the probes so they cannot consume
# the input of the kubectl call that follows.
kc_node() {
    local n status
    for n in "${NODES[@]}"; do
        status="$(limactl list --format '{{.Status}}' "$n" 2>/dev/null </dev/null)" || continue
        [[ "$status" == "Running" ]] || continue
        if limactl shell --workdir / "$n" sudo timeout 5 k3s kubectl get --raw /readyz \
            >/dev/null 2>&1 </dev/null; then
            printf '%s\n' "$n"
            return 0
        fi
    done
    echo "kc: no running node with a reachable API server among: ${NODES[*]}" >&2
    return 1
}

# kc <kubectl args...>: kubectl against the stand cluster, run on the first
# running node so it keeps working while dv-1 is stopped.
kc() {
    local node
    node="$(kc_node)" || return 1
    limactl shell --workdir / "$node" sudo k3s kubectl "$@"
}

# tb <node> <command...>: run a command in the toolbox pod of that node.
# Picks the single Running pod without deletionTimestamp, so it also works
# while a DaemonSet rollout leaves the old pod Terminating.
tb() {
    local node="$1"; shift
    local host pod
    host="$(vm_host "$node")"
    pod="$(kc -n ambar-spike get pod -l app=toolbox \
        --field-selector "spec.nodeName=$host,status.phase=Running" \
        -o go-template='{{range .items}}{{if not .metadata.deletionTimestamp}}{{.metadata.name}}{{"\n"}}{{end}}{{end}}' \
        | head -n1)"
    if [[ -z "$pod" ]]; then
        echo "tb: no running toolbox pod on $node" >&2
        return 1
    fi
    kc -n ambar-spike exec "$pod" -- bash -c "$*"
}

# stand_volume_group: returns the LVM volume group configured on ds/ambar (empty
# when the driver runs in sparse-file mode).
stand_volume_group() {
    local arg
    for arg in $(kc -n ambar-system get ds ambar -o jsonpath='{.spec.template.spec.containers[0].args[*]}' 2>/dev/null || true); do
        if [[ "$arg" == --volume-group=* ]]; then
            printf '%s\n' "${arg#--volume-group=}"
            return 0
        fi
    done
}

# lvs_of <node> <vg> <name>...: LV names in <vg> matching any of <name>...
lvs_of() {
    local node="$1" vg="$2"; shift 2
    [[ -n "$vg" ]] || return 0
    local listing pat=() name
    listing="$(vm "$node" "lvs --noheadings -o lv_name '$vg' 2>/dev/null || true")" || return 1
    for name in "$@"; do pat+=(-e "$name"); done
    grep -F "${pat[@]}" <<<"$listing" || true
}
