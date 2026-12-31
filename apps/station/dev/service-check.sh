#!/bin/bash
# The package as a user has it: the service under systemd, and an upgrade by apt in the middle of a run.
#   apps/station/dev/service-check.sh [IMAGE]     takes the latest package from apps/station/deb/, default ubuntu:26.04
# The new version is the same package under a higher number: what is checked is the way from one to the other. The
# container is privileged: systemd in it needs that. Runs on the host with Docker.
set -euo pipefail
cd "$(dirname "$0")/.."
deb=$(ls -t deb/verso-station_*.deb | head -1)
image=${1:-ubuntu:26.04} name=verso-service-check-$$
trap 'docker rm -f $name >/dev/null 2>&1 || true' EXIT
docker run -d --rm --name $name --privileged --cgroupns private --tmpfs /run --tmpfs /tmp:exec -v "$PWD/$deb:/verso.deb:ro" "$image" sh -c '
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq && apt-get install -y -qq systemd systemd-sysv dbus-user-session ffmpeg curl jq /verso.deb >/var/log/apt.log 2>&1 &&
    exec /sbin/init' >/dev/null
# most of it is apt downloading the packages, and a mirror may be slow
for _ in $(seq 400); do
    # "degraded" comes with an error code, and with pipefail a pipe to grep would lose it. It is enough here: on a
    # machine with a console of its own (GitHub, not a Mac) getty@tty1 of the container starts too, and sometimes fails
    state=$(docker exec $name systemctl is-system-running 2>/dev/null) || true
    case $state in running | degraded) ready=1; break ;; esac
    docker inspect $name >/dev/null 2>&1 || break
    sleep 1
done
[ -n "${ready:-}" ] || {
    echo "FAIL: service: systemd did not start in the container"; docker logs $name 2>&1 | tail
    # PID 1 is still the shell: apt did not end; systemd: these are the units it waits for
    docker exec $name sh -c 'echo "PID 1: $(tr "\0" " " </proc/1/cmdline | head -c 80)"; tail -5 /var/log/apt.log; systemctl list-jobs; systemctl --failed' 2>&1 | tail -40 || true
    exit 1
}
# from a file: the commands of the check must not read the rest of it as their input
docker exec -i $name sh -c 'cat >/check.sh && exec bash /check.sh </dev/null' <<'CHECK'
set -euo pipefail
useradd -m user; loginctl enable-linger user
as() { su user -s /bin/bash -c "cd; export XDG_RUNTIME_DIR=/run/user/$(id -u user); $1"; }
bad() { echo "FAIL: service: $1"; as "journalctl --user -u verso-station --no-pager | tail -30" || true; exit 1; }
up() { for _ in $(seq 150); do as "verso status" >/dev/null 2>&1 && return; sleep 0.1; done; bad "the station does not answer"; }
pid() { as "systemctl --user show -P MainPID verso-station"; }
for _ in $(seq 50); do as "systemctl --user is-active -q default.target" && break; sleep 0.2; done
as "systemctl --user enable --now verso-station 2>/dev/null && verso status" >/dev/null 2>&1 || bad "verso status right after the start, as in the Quickstart"
first=$(pid)
as "ffmpeg -nostdin -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4"

# a tool that takes its time, and a file that is still being fetched when the run is over
as 'mkdir slow && cat >slow/verso.json' <<'JSON'
{"schema_version": 1, "id": "test/slow", "version": "1.0.0", "title": "Slow", "summary": "s",
 "executor": {"type": "process", "command": "sh", "args": ["-c", "head -c 20000000 /dev/zero >\"$0/file.bin\"; sleep $1", "{output}", "{input.seconds}"]},
 "input": [{"name": "seconds", "type": "integer", "required": true}]}
JSON
as "verso tools install slow && verso tools activate test/slow --version 1.0.0" >/tmp/log 2>&1 || bad "the test tool: $(cat /tmp/log)"
run() { as "echo '{\"seconds\": $1}' | verso runs create test/slow --input -"; }
R=$(run 0); as "verso runs wait $R --timeout 1m" >/dev/null
A=$(as "verso runs view $R --json" | grep -o 'art_[0-9a-f]*' | head -1)
# both outlast the upgrade below by far, also when apt is slow: a station that has nothing left to do restarts at once
R=$(run 30); sleep 1
as "curl -sSf --limit-rate 650000 -H \"Authorization: Bearer \$(cat .local/share/verso/token)\" http://127.0.0.1:8790/api/v1/artifacts/$A/content -o fetched" 2>/tmp/fetch.log & FETCH=$!

mkdir /tmp/next; dpkg-deb -R /verso.deb /tmp/next
sed -i 's/^\(Version: .*\)/\1+next/' /tmp/next/DEBIAN/control
echo '# from the new version' >>/tmp/next/usr/lib/systemd/user/verso-station.service
dpkg-deb --root-owner-group -Znone --build /tmp/next /tmp/next.deb >/dev/null
apt-get install -y -qq /tmp/next.deb >/tmp/apt.log 2>&1 || { tail /tmp/apt.log; bad "apt upgrade"; }
Q=$(run 0); sleep 6
[ "$(pid)" = "$first" ] || bad "the station left in the middle of a run, or the run ended before the upgrade: $(as "verso runs view $R --json" | jq -r .status)"
as "verso status --json" | jq -e '.restart_pending and (.restart_by_hand | not)' >/dev/null || bad "the station restarts itself, and says it does not"
as "verso status" | grep -q "another version is installed" || bad "status does not tell of the restart"
wait $FETCH || bad "the restart broke off a download: $(cat /tmp/fetch.log)"
[ "$(as 'stat -c %s fetched')" = 20000000 ] || bad "the download is not whole"
for _ in $(seq 40); do now=$(pid); [ "$now" != "$first" ] && [ "$now" != 0 ] && break; sleep 0.5; done
[ "$now" != "$first" ] && [ "$now" != 0 ] || bad "the station did not restart"
up
[ "$(as 'systemctl --user show -P NRestarts verso-station')" = 1 ] || bad "it restarted more than once"
[ "$(as 'systemctl --user show -P NeedDaemonReload verso-station')" = no ] || bad "systemd has the old unit"
as "verso runs view $R --json" | jq -e '.status == "succeeded"' >/dev/null || bad "the run in progress was not finished"
as "verso runs wait $Q --timeout 1m" >/dev/null 2>&1 || bad "the queued run did not go on"
echo "ok  service: apt replaced the package during a run: the run and a download ended, the station restarted itself, the queued run went on"

# without a password: off until root turns it on, and then for one user only
R=$(run 0); as "verso runs wait $R --timeout 1m" >/dev/null
package=$(dpkg-deb -f /verso.deb Package) unit=verso-station-upgrade
as "verso station update" >/tmp/log 2>&1 && bad "an update nobody allowed"; grep -q update_unavailable /tmp/log || bad "no word that it is off: $(cat /tmp/log)"
mkdir /repo; sed -i 's/+next$/+next2/' /tmp/next/DEBIAN/control; dpkg-deb --root-owner-group -Znone --build /tmp/next /repo/next.deb >/dev/null
index() { (cd /repo; { dpkg-deb -f next.deb; echo "Filename: ./next.deb"; echo "Size: $(stat -c %s next.deb)"; echo "SHA256: $(sha256sum next.deb | cut -d' ' -f1)"; } >Packages); }
index; chmod -R a+rX /repo
printf 'Types: deb\nURIs: file:/repo\nSuites: ./\nTrusted: yes\n' >/etc/apt/sources.list.d/verso.sources
echo 'deb [trusted=yes] file:/nowhere ./' >/etc/apt/sources.list.d/broken.list
systemctl enable --now $unit@user.socket 2>/dev/null
useradd -m other; code=0; su other -c "curl -s --unix-socket /run/verso-station/upgrade-user.sock http://x" || code=$?
[ $code = 7 ] || bad "another user may start the update"
first=$(pid); as "verso station update" >/tmp/log 2>&1 || bad "the update: $(cat /tmp/log; journalctl -u "$unit@*" --no-pager | tail -20)"
[ "$(dpkg-query -W -f '${Version}' "$package")" = "$(dpkg-deb -f /repo/next.deb Version)" ] || bad "the package is the old one"
restarted() { for _ in $(seq 60); do now=$(pid); [ "$now" != "$first" ] && [ "$now" != 0 ] && { up; return; }; sleep 0.5; done; bad "the station did not restart after its update"; }
restarted
systemctl is-active -q $unit@user.socket || bad "the update turned itself off"
[ "$(systemctl show -P NeedDaemonReload $unit@user.socket)" = no ] || bad "systemd has the old units of the update service"
as "verso station update" >/tmp/log 2>&1 && bad "an update to the same version"; grep -q "no newer version yet" /tmp/log || bad "$(cat /tmp/log)"
# the machine is shut down in the middle, somebody else's package is broken, and another apt holds the lists
next() { sed -i "s/+next[0-9]*$/+next$1/" /tmp/next/DEBIAN/control; dpkg-deb --root-owner-group -Znone --build /tmp/next /repo/next.deb >/dev/null; index; }
updated() { [ "$(dpkg-query -W -f '${db:Status-Status} ${Version}' "$package")" = "installed $(dpkg-deb -f /repo/next.deb Version)" ]; }
printf '#!/bin/sh\nsleep 6\n' >/tmp/next/DEBIAN/preinst; chmod 755 /tmp/next/DEBIAN/preinst; next 3; rm /tmp/next/DEBIAN/preinst
first=$(pid); as "verso station update" >/tmp/log 2>&1 & U=$!
inside=; for _ in $(seq 200); do grep -qs 'tmp.ci/preinst' /proc/[0-9]*/cmdline && inside=1 && break; sleep 0.1; done
[ -n "$inside" ] || bad "the package was not caught in the middle"
systemctl stop "$unit@*.service"; wait $U || true
updated || bad "a stop broke the package off: $(dpkg-query -W -f '${Status}' "$package")"
restarted
mkdir -p /tmp/bad/DEBIAN; printf 'Package: bad\nVersion: 1\nArchitecture: all\nMaintainer: x <x@example.invalid>\nDescription: x\n' >/tmp/bad/DEBIAN/control
printf '#!/bin/sh\nexit 1\n' >/tmp/bad/DEBIAN/postinst; chmod 755 /tmp/bad/DEBIAN/postinst; dpkg-deb --build /tmp/bad /tmp/bad.deb >/dev/null; dpkg -i /tmp/bad.deb >/dev/null 2>&1 || true
# somebody else's apt: holds the lists for so many seconds
hold() {
    rm -f /tmp/held; perl -MFcntl -e 'my $lock = pack("s s x4 q q l x4", F_WRLCK, 0, 0, 0, 0); open F, ">>/var/lib/apt/lists/lock";
        fcntl(F, F_SETLK, $lock) or die "no lock: $!"; open H, ">/tmp/held"; close H; sleep shift' "$1" & H=$!
    for _ in $(seq 50); do [ -e /tmp/held ] && return; sleep 0.1; done; bad "the lock of apt was not taken"
}
next 4; first=$(pid)
# nothing is being installed yet: a shutdown must not wait for somebody else's apt
hold 60; as "verso station update" >/tmp/log 2>&1 & U=$!
sleep 2; systemctl list-units --all --no-legend "$unit@*.service" | grep -q activating || bad "the update does not wait for the other apt: $(cat /tmp/log)"
since=$SECONDS; systemctl stop "$unit@*.service"; [ $((SECONDS - since)) -le 5 ] || bad "a waiting update held the shutdown up for $((SECONDS - since)) s"
kill $H; wait $U && bad "an update that was stopped counts as done"
! updated && [ "$(dpkg-query -W -f '${db:Status-Status}' "$package")" = installed ] || bad "the stopped update touched the package"
hold 7
as "verso station update" >/tmp/log 2>&1 || bad "a broken package of somebody else or a busy apt: $(cat /tmp/log)"; updated || bad "the update is not installed"
dpkg --purge bad >/dev/null 2>&1; restarted
echo "ok  service: a shutdown does not cut dpkg off and does not wait for the rest, a busy apt is waited for, a broken package of somebody else does not matter"

rm /repo/Packages; as "verso station update" >/tmp/log 2>&1 && bad "an update from nowhere"; grep -q "not updated: E: " /tmp/log || bad "apt's reason is lost: $(cat /tmp/log)"
echo "ok  service: the station installed its new version through $unit, for its user only, and restarted"

# an engine that somebody started inside the service must live
as "systemctl --user stop verso-station"
as "mkdir -p .config/systemd/user/verso-station.service.d && printf '[Service]\nExecStartPre=/bin/sh -c \"sleep 1000 &\"\n' >.config/systemd/user/verso-station.service.d/test.conf && systemctl --user daemon-reload && systemctl --user start verso-station"
up; first=$(pid)
cp /usr/bin/verso-station /tmp/copy; mv /tmp/copy /usr/bin/verso-station
as "verso status --json" | jq -e .restart_by_hand >/dev/null || bad "verso station update would promise a restart that does not come"
sleep 14
[ "$(pid)" = "$first" ] || bad "the restart stopped another process of the service"
as "journalctl --user -u verso-station --no-pager" | grep -q "it would stop other processes" || bad "no word about why the restart waits"
as "verso status --json" | jq -e .restart_by_hand >/dev/null || bad "status does not say that somebody has to restart it"
echo "ok  service: with another process inside the service the station waits to be restarted by hand"

apt-get remove -y -qq "$package" >/tmp/log 2>&1 || bad "apt remove: $(tail /tmp/log)"
! systemctl is-active -q $unit@user.socket && [ -z "$(find /etc/systemd/system /run/verso-station -name 'verso-station-upgrade*' -o -name 'upgrade-*' 2>/dev/null)" ] || bad "the update service is left after the package"
echo "ok  service: removing the package takes the update service with it"
CHECK
