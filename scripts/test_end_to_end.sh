#!/usr/bin/env bash
# Boots a throwaway Debian VM, installs the server and commander with the shipped systemd units and
# knocks on it with the client running on the host. Nothing is installed on the host.
set -euo pipefail

IMAGE=debian-13-genericcloud-amd64.qcow2
IMAGE_URL=https://cloud.debian.org/images/cloud/trixie/latest
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/ruroco-e2e"
BIN_DIR=./target/x86_64-unknown-linux-gnu/debug
CLIENT="$BIN_DIR/client"
EXECUTED=/opt/ruroco_test/executed

for tool in qemu-system-x86_64 qemu-img genisoimage ssh ssh-keygen curl sha512sum; do
    command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done

WORK_DIR="$(mktemp -d)"
QEMU_PID=""
SSH_PORT=$((20000 + RANDOM % 10000))
UDP_PORT=$((30000 + RANDOM % 2000))
export RUROCO_CONF_DIR="$WORK_DIR/client"

vm() {
    ssh -q -i "$WORK_DIR/id" -p "$SSH_PORT" -o BatchMode=yes -o ConnectTimeout=3 \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null root@127.0.0.1 "$@"
}

install_file() { # <source> <target> <owner:group> <mode>
    vm "cat > '$2' && chown '$3' '$2' && chmod '$4' '$2'" <"$1"
}

cleanup() {
    status=$?
    trap - EXIT
    if [ "$status" -ne 0 ]; then
        echo "--- FAILED, server side logs:" >&2
        vm "journalctl -u 'ruroco*' --no-pager -o cat | tail -n 60" >&2 || tail -n 40 "$WORK_DIR/serial.log" >&2 || true
    fi
    if [ -n "$QEMU_PID" ]; then
        kill "$QEMU_PID" 2>/dev/null || true
        wait "$QEMU_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK_DIR"
    exit "$status"
}
trap cleanup EXIT

download_image() {
    mkdir -p "$CACHE_DIR"
    curl -fsSL --retry 3 "$IMAGE_URL/SHA512SUMS" | grep " $IMAGE\$" >"$WORK_DIR/sums"
    if (cd "$CACHE_DIR" && sha512sum --status -c "$WORK_DIR/sums" 2>/dev/null); then return; fi
    echo "downloading $IMAGE ..."
    curl -fsSL --retry 3 "$IMAGE_URL/$IMAGE" -o "$CACHE_DIR/$IMAGE"
    (cd "$CACHE_DIR" && sha512sum --quiet -c "$WORK_DIR/sums")
}

start_vm() {
    ssh-keygen -q -t ed25519 -N '' -C ruroco-e2e -f "$WORK_DIR/id"
    cat >"$WORK_DIR/user-data" <<EOF
#cloud-config
disable_root: false
users:
  - name: root
    ssh_authorized_keys: ["$(cat "$WORK_DIR/id.pub")"]
EOF
    echo "instance-id: ruroco-e2e" >"$WORK_DIR/meta-data"
    genisoimage -quiet -output "$WORK_DIR/seed.iso" -volid cidata -joliet -rock \
        "$WORK_DIR/user-data" "$WORK_DIR/meta-data"
    qemu-img create -q -f qcow2 -b "$CACHE_DIR/$IMAGE" -F qcow2 "$WORK_DIR/disk.qcow2"

    qemu-system-x86_64 -accel kvm -accel tcg -cpu max -smp 2 -m 1024 -display none \
        -serial "file:$WORK_DIR/serial.log" \
        -drive "file=$WORK_DIR/disk.qcow2,if=virtio" \
        -drive "file=$WORK_DIR/seed.iso,if=virtio,format=raw,readonly=on" \
        -nic "user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22,hostfwd=udp:127.0.0.1:$UDP_PORT-:80" &
    QEMU_PID=$!

    for _ in $(seq 150); do
        kill -0 "$QEMU_PID" 2>/dev/null || { echo "qemu exited early" >&2; return 1; }
        if vm true; then return; fi
        sleep 2
    done
    echo "VM did not become reachable" >&2
    return 1
}

install_server() {
    vm "useradd --system --user-group --shell /bin/false ruroco && mkdir -p /opt/ruroco_test \
        && install -d -o root -g ruroco -m 750 /etc/ruroco"
    install_file "$BIN_DIR/server" /usr/local/bin/ruroco-server ruroco:ruroco 500
    install_file "$BIN_DIR/commander" /usr/local/bin/ruroco-commander root:root 100
    install_file "$WORK_DIR/ruroco.key" /etc/ruroco/ruroco.key root:ruroco 640
    install_file tests/files/config_end_to_end.toml /etc/ruroco/config.toml root:ruroco 640
    install_file tests/files/commands_end_to_end.toml /etc/ruroco/commands.toml root:root 600
    for unit in ruroco.service ruroco.socket ruroco-commander.service; do
        install_file "systemd/$unit" "/etc/systemd/system/$unit" root:root 644
    done
    vm "systemctl daemon-reload"
    restart_server
}

restart_server() { # also resets the server's limit of one logged packet error per 5 seconds
    LOG_SINCE="$(vm "date '+%F %T'")"
    vm "systemctl restart ruroco-commander.service ruroco.service"
    wait_for_log "Running server on"
}

wait_for_log() {
    for _ in $(seq 20); do
        if vm "journalctl -u 'ruroco*' --since '$LOG_SINCE' -o cat | grep -qF '$1'"; then return; fi
        sleep 0.5
    done
    echo "server side never logged: $1" >&2
    return 1
}

send() { # <key file> [client args...]
    local key="$1"
    shift
    sleep 1 # stay below the server's default limit of 2 requests per second and IP
    LOG_SINCE="$(vm "date '+%F %T'")"
    "$CLIENT" send -a "127.0.0.1:$UDP_PORT" -k "$key" "$@" >/dev/null
}

send_unanswered() { # <key file> [client args...]
    if send "$@" 2>/dev/null; then echo "the server must not answer" >&2; return 1; fi
}

send_failing() { # <expected message> <key file> [client args...]
    local expected="$1" output
    shift
    sleep 1
    LOG_SINCE="$(vm "date '+%F %T'")"
    if output="$("$CLIENT" send -a "127.0.0.1:$UDP_PORT" -k "$@" 2>&1)"; then
        echo "send must fail" >&2
        return 1
    fi
    grep -qF "$expected" <<<"$output" || { echo "unexpected output: $output" >&2; return 1; }
}

expect_executions() {
    local actual
    for _ in $(seq 20); do
        actual="$(vm "cat $EXECUTED 2>/dev/null | wc -l")"
        [ "$actual" -lt "$1" ] || break
        sleep 0.5
    done
    [ "$actual" -eq "$1" ] || { echo "expected $1 executions, got $actual" >&2; return 1; }
}

download_image
mkdir -p "$RUROCO_CONF_DIR"
"$CLIENT" gen >"$WORK_DIR/ruroco.key"
"$CLIENT" gen >"$WORK_DIR/unknown.key"
echo "booting VM ..."
start_vm
install_server

echo "TEST a valid packet runs the command with the client's IP"
send "$WORK_DIR/ruroco.key"
expect_executions 1
[ "$(vm "cat $EXECUTED")" = "10.0.2.2" ] # the host, as seen from qemu's user network

echo "TEST a replayed counter is rejected"
cp "$RUROCO_CONF_DIR/counter" "$WORK_DIR/counter"
for _ in 1 2 3; do send "$WORK_DIR/ruroco.key"; done # more than the client's attempts per send
expect_executions 4
cp "$WORK_DIR/counter" "$RUROCO_CONF_DIR/counter"
send_unanswered "$WORK_DIR/ruroco.key"
wait_for_log "is on blocklist"
expect_executions 4

echo "TEST the replay protection survives a restart"
restart_server
cp "$WORK_DIR/counter" "$RUROCO_CONF_DIR/counter"
send_unanswered "$WORK_DIR/ruroco.key"
wait_for_log "is on blocklist"
expect_executions 4

echo "TEST an unknown key is rejected"
restart_server
send_unanswered "$WORK_DIR/unknown.key"
wait_for_log "Could not find key for id"
expect_executions 4

echo "TEST an unknown command is not executed"
send_failing "no command with this name" "$WORK_DIR/ruroco.key" -c does_not_exist
wait_for_log "Unknown command name"
expect_executions 4

echo "TEST a failing command is reported to the client"
send_failing "the command failed" "$WORK_DIR/ruroco.key" -c failing
wait_for_log "Execution was not successful"

echo "TEST the server still works afterwards"
"$CLIENT" reseed >/dev/null
send "$WORK_DIR/ruroco.key"
expect_executions 5
vm "systemctl is-active --quiet ruroco.service ruroco-commander.service"

echo "all end to end tests passed"
