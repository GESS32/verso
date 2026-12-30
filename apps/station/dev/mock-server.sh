#!/bin/sh
# Start the mock server for clients on this machine: http://127.0.0.1:8792. Arguments go to verso-mock.
# To reach it from a phone in a trusted network: HOST=0.0.0.0 apps/station/dev/mock-server.sh
set -e
# The same port inside: the mock tells its clients its own addresses, and with another port they would go to another mock.
PORT="${PORT:-8792}"
VERSO_PUBLISH="${HOST:-127.0.0.1}:$PORT:$PORT"; VERSO_NO_LOCK=1; export VERSO_PUBLISH VERSO_NO_LOCK
exec "$(dirname "$0")/run.sh" cargo run --locked -q -p verso-mock -- --listen "0.0.0.0:$PORT" "$@"
