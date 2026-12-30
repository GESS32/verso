#!/bin/bash
# The tool sandbox under Ubuntu's own kernel and AppArmor, which containers do not show: 24.04 gives user namespaces
# only to programs with a profile. Installs the latest package from apps/station/deb/ and runs a tool in the sandbox.
#   apps/station/dev/kernel-check.sh          in a virtual machine with Ubuntu 24.04, in Docker; the first run prepares it
#   apps/station/dev/kernel-check.sh --here   on this very system, with sudo: for the throwaway machines of CI
set -euo pipefail
cd "$(dirname "$0")/.."
deb=$(ls -t deb/verso-station_*.deb | head -1)

inside() { cat <<'CHECK'
set -euo pipefail
bad() { echo "FAIL: kernel: $1"; journalctl --user -u verso-station --no-pager 2>/dev/null | tail -20; exit 1; }
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
[ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = 1 ] || bad "this system does not restrict user namespaces, nothing to check"
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$1" >/tmp/apt.log 2>&1 || { tail /tmp/apt.log; bad "apt install"; }
! bwrap --unshare-user --ro-bind / / true 2>/dev/null || bad "bubblewrap works without the station: the check would pass with no profile"
sudo loginctl enable-linger "$USER"
for _ in $(seq 50); do systemctl --user is-active -q default.target && break; sleep 0.2; done
systemctl --user enable --now verso-station 2>/dev/null
for _ in $(seq 100); do verso status >/dev/null 2>&1 && break; sleep 0.2; done
verso status >/dev/null 2>&1 || bad "the station does not start"
dir=$(mktemp -d); cat >"$dir/verso.json" <<'JSON'
{"schema_version": 1, "id": "test/inside", "version": "1.0.0", "title": "Inside", "summary": "s", "input": [],
 "executor": {"type": "process", "command": "sh", "args": ["-c",
  "ls /proc | grep -c '^[0-9]' >\"$0/processes\"; unshare -U true 2>/dev/null && echo yes >\"$0/nested\" || echo no >\"$0/nested\"", "{output}"]}}
JSON
verso tools install "$dir" >/dev/null 2>&1 && verso tools activate test/inside --version 1.0.0 >/dev/null || bad "the test tool"
verso run test/inside -o "$dir/out" --timeout 1m >/tmp/run.log 2>&1 || { cat /tmp/run.log; bad "a run in the sandbox"; }
[ "$(cat "$dir/out/processes")" -lt 10 ] || bad "the tool sees the processes of the system"
[ "$(cat "$dir/out/nested")" = no ] || bad "the tool may make namespaces of its own"
echo "ok  kernel: $(. /etc/os-release; echo "$PRETTY_NAME"), $(uname -r): the package brings its AppArmor profile, the station starts, a tool runs in the sandbox; other programs stay restricted"
CHECK
}

if [ "${1:-}" = --here ]; then
    sudo apt-get update -qq >/dev/null   # the lists of an image are older than the files in the archive
    bash -c "$(inside)" check "$PWD/$deb"
    exit
fi

docker build -q -t verso-vm - >/dev/null <<'IMAGE'
FROM ubuntu:26.04
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    qemu-system-arm qemu-system-x86 qemu-efi-aarch64 qemu-utils cloud-image-utils openssh-client curl ca-certificates >/dev/null
IMAGE
kvm=(); [ ! -e /dev/kvm ] || kvm=(--device /dev/kvm)
# the volume keeps the system, so it is prepared once: `docker volume rm verso-vm` starts over
docker run --rm -i ${kvm[@]+"${kvm[@]}"} -v verso-vm:/vm -v "$PWD/$deb:/verso.deb:ro" -e CHECK="$(inside)" verso-vm \
    bash -c 'cat >/run.sh; exec bash /run.sh </dev/null' <<'VM'   # from a file: ssh would read the rest of it as its input
set -euo pipefail
arch=$(dpkg --print-architecture) ready=/vm/24.04.qcow2 key=/vm/key
image=ubuntu-24.04-minimal-cloudimg-$arch.img from=https://cloud-images.ubuntu.com/minimal/releases/noble/release
accel=tcg,thread=multi cpu=max; [ ! -e /dev/kvm ] || accel=kvm cpu=host
case $arch in
    arm64) qemu=(qemu-system-aarch64 -M virt -bios /usr/share/qemu-efi-aarch64/QEMU_EFI.fd); [ $cpu = host ] || cpu=cortex-a72 ;;
    amd64) qemu=(qemu-system-x86_64 -M q35) ;;
esac
boot() {
    "${qemu[@]}" -accel $accel -cpu $cpu -smp 4 -m 2048 -display none -serial file:/tmp/console \
        -drive if=virtio,file="$1",cache=unsafe ${2:+-drive if=virtio,format=raw,file="$2"} \
        -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:2222-:22 2>/tmp/qemu &
    vm=$!
    for _ in $(seq 150); do at true 2>/dev/null && return; kill -0 $vm || break; sleep 1; done
    cat /tmp/qemu; tail -20 /tmp/console; echo "FAIL: kernel: the virtual machine did not start"; exit 1
}
at() { ssh -i $key -p 2222 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=3 user@127.0.0.1 "$@"; }
if [ ! -e $ready ]; then
    echo "preparing Ubuntu 24.04, once"
    cd /vm; rm -f key key.pub; ssh-keygen -q -t ed25519 -N '' -f $key
    curl -fsSO "$from/$image"; curl -fsS "$from/SHA256SUMS" | grep " \*$image\$" | sha256sum -c --quiet
    cat >/tmp/user <<CLOUD
#cloud-config
users: [{name: user, shell: /bin/bash, sudo: "ALL=(ALL) NOPASSWD:ALL", ssh_authorized_keys: ["$(cat key.pub)"]}]
CLOUD
    echo 'instance-id: verso' >/tmp/meta; cloud-localds /tmp/seed.img /tmp/user /tmp/meta
    qemu-img convert -O qcow2 "$image" /vm/new.qcow2; qemu-img resize -q /vm/new.qcow2 8G; rm "$image"
    boot /vm/new.qcow2 /tmp/seed.img
    at 'cloud-init status --wait >/dev/null; sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends bubblewrap dbus-user-session >/dev/null 2>&1
        sudo touch /etc/cloud/cloud-init.disabled; sudo systemctl disable -q apt-daily.timer apt-daily-upgrade.timer unattended-upgrades 2>/dev/null; sync; sudo poweroff' || true
    wait $vm; mv /vm/new.qcow2 $ready
fi
qemu-img create -q -f qcow2 -b $ready -F qcow2 /tmp/disk.qcow2
boot /tmp/disk.qcow2
at 'cat >/tmp/verso.deb' </verso.deb
at 'cat >/tmp/check.sh' <<<"$CHECK"   # a file: a command of the check could read the rest of it as its input
code=0; at "bash /tmp/check.sh /tmp/verso.deb" || code=$?
kill $vm; exit $code
VM
