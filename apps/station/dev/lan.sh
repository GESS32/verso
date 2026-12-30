#!/bin/bash
# Network access: HTTPS with a pinned key, separate device tokens, revocation.
set -euo pipefail
export PATH="/src/target/debug:$PATH"; cargo build --locked -q
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_TOOL_READ VERSO_TOOL_WRITE; T=$(mktemp -d); cd "$T"; trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
IP=$(hostname -I | awk '{print $1}'); URL=https://$IP:8443; TOOL=verso/extract-audio
export VERSO_CONFIG="$T/server.json"
bad() { echo "FAIL: network: $1"; cat out err log 2>/dev/null; exit 1; }
ok() { echo "ok  network: $1"; }
code() { local want=$1 got=0; shift; "$@" >out 2>err || got=$?; [ $got = "$want" ] || bad "exit code $got instead of $want: $*"; }
start() {
    local data=$1; shift
    verso-station --listen 127.0.0.1:8795 --data-dir "$data" "$@" 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8795/health >/dev/null && return; sleep 0.1; done; bad "the server did not start"
}
stop() { kill $SERVER; wait $SERVER 2>/dev/null || true; }
printed() { grep -o 'sha256:[0-9a-f]*' log; }
# Each device has its own settings, as on separate machines.
on() { local device=$1; shift; VERSO_CONFIG="$T/$device/config.json" verso "$@"; }
api() { curl -sk -H "Authorization: Bearer $(cat "$1.token")" "${@:3}" "$URL/api/v1/$2"; }
ffmpeg -nostdin -v error -f lavfi -i testsrc=d=1 -f lavfi -i sine=d=1 -shortest clip.mp4

code 1 verso-station --listen "$IP:8795" --data-dir data
start data
! curl -sk -m 2 "http://$IP:8795/health" && ! curl -sk -m 2 $URL/health || bad "reachable from the network by default"
stop; start data --listen-https "$IP:8443"; KEY=$(printed)
verso profile add local --url http://127.0.0.1:8795 --token-file data/token --admin-token-file data/admin-token >/dev/null
verso profile use local >/dev/null
verso tools install /src/tools/extract-audio >/dev/null 2>&1; verso tools activate $TOOL --version 1.0.4 >/dev/null
[ "$(stat -c %a data/tls-key.pem)" = 600 ] || bad "key permissions"
[ "$KEY" = "sha256:$(openssl pkey -in data/tls-key.pem -pubout -outform der 2>/dev/null | sha256sum | cut -d' ' -f1)" ] || bad "fingerprint"
ok "off by default; the fingerprint matches the one computed by OpenSSL"

for d in phone laptop; do
    mkdir $d; verso devices add $d >$d.token 2>hint; grep -q -- "--url $URL --fingerprint $KEY" hint || bad "connection hint"
done
! grep -rqaf phone.token data log || bad "the token is stored or logged"
on phone profile add home --url "$URL" >/dev/null; on phone profile use home >/dev/null
code 4 on phone auth login --with-token <phone.token; grep -q "not trusted" err && grep -q "$KEY" err || bad "unknown key"
on phone profile add home --url "$URL" --fingerprint "sha256:$(printf '0%.0s' $(seq 64))" >/dev/null
code 4 on phone auth login --with-token <phone.token; grep -q "different key" err || bad "wrong key"
code 2 on phone profile add x --url http://127.0.0.1:8795 --fingerprint "$KEY"
ok "an unknown or wrong key is refused before the token is sent"
for d in phone laptop; do
    on $d profile add home --url "$URL" --fingerprint "$KEY" >/dev/null; on $d profile use home >/dev/null
    code 4 on $d auth status; grep -q "no token: run verso devices pair NAME" err || bad "no token, and no word on pairing"
    code 4 on $d auth login --with-token <<<wrong; code 4 on $d auth status
    code 0 on $d auth login --with-token <$d.token; code 0 on $d auth login --with-token <$d.token; code 0 on $d auth status
    [ "$(find $d/tokens -type f | wc -l)" = 1 ] && [ "$(stat -c %a $d/tokens/*)" = 600 ] || bad "saved token"
done
ok "sign-in checks the token and saves it for the owner only"

R=$(on phone runs create $TOOL --file video=clip.mp4 2>/dev/null); on phone runs wait "$R" --timeout 30s >/dev/null 2>&1 || bad "run"
A=$(on laptop runs view "$R" --json | jq -r '.artifacts[0].artifact_id'); on laptop artifacts download "$A" --output a.wav >/dev/null
ffprobe -v error a.wav || bad "result"
code 4 on phone devices list; grep -q permission_denied err || bad "client rights"
verso devices add tablet --role admin >tablet.token 2>/dev/null
[ "$(api tablet admin/devices | jq -r '[.devices[] | "\(.name) \(.permissions | index("devices.manage") != null) \(.last_used_at != null)"] | join(", ")')" = \
    "phone false true, laptop false true, tablet true true" ] || bad "device list"
[ "$(api tablet admin/devices -o /dev/null -w '%{http_code}' -X POST -d '{"name": " "}')" = 422 ] || bad "empty name"
[ "$(api tablet admin/devices | jq -r '[.devices[].role] | join(" ")')" = "client client admin" ] || bad "device roles"
[ "$(api tablet admin/devices -H 'Accept-Language: ru' | jq -r '[.roles[] | "\(.role) \(.grantable) \(.title | test("^[A-Z]"))"] | join(", ")')" = \
    "client true false, admin true false" ] || bad "the roles are not named in the client's language"
ok "two devices share runs; only an administrator manages devices"

# Permissions: a narrow device sees only its tools and its own runs; a change works on the next request.
verso devices add kiosk --allow "tools.run:$TOOL" >kiosk.token 2>/dev/null
[ "$(api kiosk tools | jq -r '[.tools[].tool_id] | join(",")')" = "$TOOL" ] || bad "narrow catalog"
[ "$(api kiosk tools/verso/none -o /dev/null -w '%{http_code}')" = 404 ] || bad "a tool outside the permissions"
[ "$(api kiosk runs/$R -o /dev/null -w '%{http_code}')" = 404 ] && [ "$(api kiosk runs | jq '.runs | length')" = 0 ] ||
    bad "another device's runs"
[ "$(api kiosk stats -o out -w '%{http_code}')" = 403 ] && jq -e '.required == "stats"' out >/dev/null || bad "stats"
api kiosk me | jq -e --arg p "tools.run:$TOOL" '.device.name == "kiosk" and .permissions == [$p]' >/dev/null || bad "me"
KIOSK=$(api kiosk me | jq -r .device.device_id)
verso devices edit "$KIOSK" --allow runs.all --allow stats >/dev/null
[ "$(api kiosk runs/$R -o /dev/null -w '%{http_code}')" = 200 ] && [ "$(api kiosk stats -o /dev/null -w '%{http_code}')" = 200 ] ||
    bad "added permissions"
(api kiosk stats/stream -N -m 15 -o /dev/null || true) & S=$!
sleep 1; SECONDS=0; verso devices edit "$KIOSK" --deny stats >/dev/null; wait $S; [ $SECONDS -lt 3 ] || bad "the stream went on"
ok "a device sees only its tools and runs; a permission works from the next request and its stream is cut"

[ "$(api tablet admin/devices -o out -w '%{http_code}' -X POST -d '{"name": "x", "permissions": ["tools.trust"]}')" = 403 ] ||
    bad "tools.trust given over the network"
TABLET=$(api tablet me | jq -r .device.device_id)
[ "$(api tablet admin/devices/$TABLET -o /dev/null -w '%{http_code}' -X PATCH -d '{"permissions": ["tools.trust"]}')" = 403 ] ||
    bad "a device gave itself tools.trust"
verso devices add root --role admin --allow tools.trust >/dev/null 2>&1
ROOT=$(verso devices list --json | jq -r '.devices[] | select(.name == "root") | .device_id')
[ "$(api tablet admin/devices/$ROOT -o /dev/null -w '%{http_code}' -X DELETE)" = 403 ] || bad "a stronger device revoked"
[ "$(api tablet admin/devices/$KIOSK -w '%{http_code}' -o out -X PATCH -d '{"permissions": ["chat"]}')" = 403 ] &&
    jq -e '.code == "permission_denied"' out >/dev/null || bad "a device narrowed a client over the network"
[ "$(api tablet admin/devices/$KIOSK/name -o /dev/null -w '%{http_code}' -X PATCH -d '{"name": "Changed"}')" = 403 ] ||
    bad "a device renamed a client by its ID over the network"
verso devices edit "$KIOSK" --allow chat >/dev/null
verso devices list --json | jq -e '.devices[] | select(.name == "kiosk") | .permissions | index("chat") != null' >/dev/null ||
    bad "the local edit did not give chat"
[ "$(api tablet admin/devices -o /dev/null -w '%{http_code}' -X POST -d '{"name": "x", "permissions": ["runs.al"]}')" = 400 ] ||
    bad "an unknown permission"
verso devices revoke "$ROOT" >/dev/null
ok "a device gives no more than it has; over the network it changes nothing, the local administrator alone does, and only the server's administrator token gives tools.trust"

# Pairing: a one-time code instead of carrying the token over.
verso devices pair watch >pair.code 2>hint; CODE=$(cat pair.code)
grep -q "address $URL" hint && grep -q "code    $CODE" hint && grep -q "█" hint && grep -q "^  verso://pair?url=$URL&fingerprint=" hint ||
    bad "pairing hint, link and QR code"
! grep -rqa "$CODE" data log || bad "the pairing code is stored or logged"
[ "$(api phone admin/pairings -o /dev/null -w '%{http_code}' -X POST -d '{"name": "x"}')" = 403 ] || bad "a client creates pairing codes"
mkdir watch; on watch profile add home --url "$URL" --fingerprint "sha256:$(printf '0%.0s' $(seq 64))" >/dev/null
code 4 on watch auth pair "$CODE"; grep -q "different key" err || bad "pairing with a wrong key"
on watch profile add home --url "$URL" --fingerprint "$KEY" >/dev/null
code 0 on watch auth pair "$(tr A-Z a-z <pair.code | tr -d -)"; code 0 on watch status
mkdir late; on late profile add home --url "$URL" --fingerprint "$KEY" >/dev/null
code 2 on late auth pair "$CODE"; grep -q pairing_invalid err || bad "a pairing code worked twice"
[ "$(verso devices list --json | jq -r '.devices[] | select(.name == "watch") | .permissions | join(" ")')" = "tools.run:* runs.all chat stats" ] || bad "paired device"
ok "a pairing code is checked against the key, works once and is not kept"

CODE=$(verso devices pair spare 2>/dev/null)
redeem() { curl -sk -o /dev/null -w '%{http_code}\n' -X POST -d "{\"code\": \"$1\"}" "$URL/api/v1/pairings/redeem"; }
# Sent at once: tries are counted in order, not after the lookup.
TRIES=(); for i in $(seq 30); do redeem "WRONG-$i" >"try.$i" & TRIES+=($!); done; wait "${TRIES[@]}"
[ "$(cat try.* | grep -c 404)" = 10 ] && [ "$(cat try.* | grep -c 429)" = 20 ] || bad "parallel wrong codes: $(cat try.* | sort | uniq -c)"
[ "$(redeem "$CODE")" = 429 ] || bad "pairing is not locked after 10 wrong codes"
grep -q "too many wrong pairing codes from" log || bad "lock log"
CODE=$(verso devices pair spare 2>/dev/null); [ "$(redeem "$CODE")" = 201 ] || bad "a new code after the lock"
ok "ten wrong codes from one address lock it, also when sent at once; a new code works"

verso devices add chief --role admin 2>/dev/null >chief.token
CHIEF=$(verso devices list --json | jq -r '.devices[] | select(.name == "chief") | .device_id')
CODE=$(api chief admin/pairings -X POST -d '{"name": "heir"}' | jq -r .code); [ "${#CODE}" = 9 ] || bad "a device with devices.manage makes no code"
verso devices revoke "$CHIEF" >/dev/null; [ "$(redeem "$CODE")" = 404 ] || bad "the code of a revoked device still works"
ok "a pairing code does not outlive the device that made it"

cp data/token file.token; cp data/admin-token file-admin.token
for t in file file-admin; do [ "$(api $t status -o /dev/null -w '%{http_code}')" = 401 ] || bad "$t token works from the network"; done
code 0 verso status; code 0 verso devices list
ok "tokens from the server's files work only on its own machine"

# A large file is sent slowly when the token is revoked.
head -c 60M /dev/urandom >big.bin
SQL="INSERT INTO artifacts (id, run_id, name, size, media_type) SELECT 'art_big', run_id, 'big.bin', 62914560, 'application/octet-stream' FROM artifacts LIMIT 1"
python3 -c 'import sqlite3, sys; c = sqlite3.connect("data/verso.db"); c.execute(sys.argv[1]); c.commit()' "$SQL"; cp big.bin data/artifacts/art_big
P=()
for d in phone laptop; do
    (got=0; api $d artifacts/art_big/content --limit-rate 15M -o $d.bin || got=$?; echo $got >$d.code) & P+=($!)
done
(got=0; api phone uploads --limit-rate 1M -T big.bin -X POST -o up.json -w '%{http_code}' >up.status || got=$?; echo $got >up.code) & P+=($!)
sleep 1; PHONE=$(verso devices list --json | jq -r '.devices[] | select(.name == "phone") | .device_id')
verso devices revoke "$PHONE" >/dev/null; SECONDS=0
wait "${P[0]}" "${P[2]}"; [ $SECONDS -lt 3 ] || bad "revocation took $SECONDS s"; wait "${P[1]}"
[ "$(cat phone.code)" != 0 ] && [ "$(stat -c %s phone.bin)" -lt 62914560 ] || bad "the download went on after the revocation"
[ "$(cat up.code)" != 0 ] || [ "$(cat up.status)" = 401 ] || bad "the upload went on after the revocation"
[ "$(cat laptop.code)" = 0 ] && cmp big.bin laptop.bin || bad "the other device was disturbed"
code 4 on phone status; code 0 on laptop runs view "$R"; code 2 verso devices revoke "$PHONE"
ok "revoking one device breaks off its transfers and does not affect the other"

# Silent strangers must not delay others.
python3 - "$IP" <<'PY' & QUIET=$!
import socket, sys, time
held = [socket.create_connection((sys.argv[1], 8443)) for _ in range(30)]
time.sleep(30)
PY
sleep 0.5; SECONDS=0; code 0 on laptop status; [ $SECONDS -lt 2 ] || bad "silent connections delay others"; kill $QUIET
# Another address that opens all it can gets a part of the connections, and the others still get in.
HELD=$(python3 - "$IP" <<'PY'
import socket, subprocess, sys
held = [socket.create_connection((sys.argv[1], 8443), source_address=("127.0.0.2", 0)) for _ in range(200)]
code = subprocess.run(["curl", "-sk", "-m", "5", "-o", "/dev/null", "-w", "%{http_code}", f"https://{sys.argv[1]}:8443/api/v1/status"],
                      capture_output=True, text=True).stdout
open_now = 0
for s in held:
    s.settimeout(0.02)
    try: s.recv(1)
    except TimeoutError: open_now += 1
    except OSError: pass
print(open_now, code)
PY
)
[ "$HELD" = "128 401" ] || bad "connections left to one address, and the answer to another: $HELD"
grep -q "too many open connections" log || bad "no word on the closed connections"
stop; start data --listen-https 0.0.0.0:8443; [ "$(printed)" = "$KEY" ] || bad "the key changed after a restart"; code 0 on laptop status
verso devices add spare 2>hint >/dev/null; grep -q https://STATION_ADDRESS:8443 hint || bad "address hint"
verso devices pair spare 2>hint >/dev/null; grep -q "listens on all interfaces" hint && ! grep -q "█" hint || bad "pairing without an address"
verso devices pair spare --address "$IP" 2>hint >/dev/null; grep -q "address $URL" hint || bad "pairing --address"
stop; start other --listen-https "$IP:8443"; code 4 on laptop status; grep -q "different key" err || bad "replaced server"; stop
ok "the key survives a restart; another server at the same address is refused"
start data --listen-https 0.0.0.0:8443 --address pc.local
grep -q "0.0.0.0 takes IPv4 connections only" log || bad "no word on IPv6 behind a .local name"
stop; start data --listen-https '[::]:8443' --address pc.local; code 0 on laptop status
! grep -q "IPv4 connections only" log || bad "a needless word on IPv6"
[ ! -e /proc/net/if_inet6 ] || [ ! -s /proc/net/if_inet6 ] ||
    [ "$(curl -sk -o /dev/null -w '%{http_code}' 'https://[::1]:8443/api/v1/me')" = 401 ] || bad "[::] does not take IPv6"
stop; ok "[::] takes IPv4 and IPv6; 0.0.0.0 with a .local name is warned about"
start data --listen-https "$IP:8443,127.0.0.2:8443,10.255.255.1:8443" --address "$IP,pc.example:9443"
grep -q "cannot listen on 10.255.255.1:8443.*trying again" log || bad "an address that is not up yet"
grep -q "clients reach the server by https://$IP:8443, https://pc.example:9443" log || bad "the server's addresses"
verso devices pair spare 2>hint >/dev/null
grep -q "address $URL" hint && grep -q "address https://pc.example:9443" hint && grep -q -- "--url $URL --url https://pc.example:9443" hint ||
    bad "pairing with several addresses"
on laptop profile add multi --url https://10.255.255.1:8443 --url https://127.0.0.2:8443 --fingerprint "$KEY" >/dev/null
code 0 on laptop --profile multi auth login --with-token <laptop.token
grep -q "also reached by $URL" err && grep -q "also reached by https://pc.example:9443" err || bad "addresses from /me"
SECONDS=0; code 0 on laptop --profile multi status; [ $SECONDS -lt 3 ] || bad "the answering address took $SECONDS s"
urls() { on laptop --json profile list | jq -c --arg n "$1" '.profiles[] | select(.name == $n) | [.url] + .more_urls'; }
urls multi | jq -e --arg u "$URL" 'contains([$u, "https://pc.example:9443"])' >/dev/null || bad "learned addresses are saved"
code 0 on laptop --profile multi auth status; ! grep -q "also reached" err || bad "known addresses are learned again"
# auth status only reads: it names a missing address, profile refresh adds it.
on laptop profile add single --url https://127.0.0.2:8443 --fingerprint "$KEY" --token-file laptop.token >/dev/null
code 0 on laptop --profile single auth status --json; grep -q "profile refresh single" err && jq -e '.missing_addresses | length == 2' out >/dev/null &&
    [ "$(urls single)" = '["https://127.0.0.2:8443"]' ] || bad "auth status wrote the profile or named nothing"
code 0 on laptop profile refresh single; grep -q "added $URL" out && [ "$(urls single | jq length)" = 3 ] || bad "profile refresh"
stop
ok "several addresses: one not up yet is retried, pairing lists all, the client takes the one that answers and learns the rest"
openssl req -x509 -newkey rsa:2048 -nodes -keyout own.key -out own.crt -subj /CN=home -days 30 2>/dev/null
start data --listen-https "$IP:8443" --tls-cert own.crt --tls-key own.key
[ "$(printed)" = "sha256:$(openssl x509 -in own.crt -pubkey -noout | openssl pkey -pubin -outform der | sha256sum | cut -d' ' -f1)" ] || bad "own certificate"
on laptop profile add own --url "$URL" --fingerprint "$(printed)" >/dev/null; code 0 on laptop --profile own auth login --with-token <laptop.token; stop
ok "your own certificate works"
