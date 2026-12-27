#!/bin/sh
# Starts a server with PostgreSQL, and runs the tests that need one. Arguments are for the tests, as in
# `tests/postgres/run.sh transfers`.
#
# This needs podman. The server is gone afterwards, with all it had. `POSTGRES` says which one it is.
set -eu
cd "$(dirname "$0")/../.."
name="cns-postgres-$$"
trap 'podman rm -f "$name" > /dev/null 2>&1 || true' EXIT
trap 'exit 1' INT TERM

# Everything is in memory, and only for this computer. In the order of `C`, texts are sorted as in
# SQLite. It looks after its tables as often as it can, so that this happens in the middle of everything.
podman run -d --name "$name" -p 127.0.0.1::5432 \
    -e POSTGRES_USER=me -e POSTGRES_PASSWORD=secret -e POSTGRES_INITDB_ARGS='--locale=C --encoding=UTF8' \
    --tmpfs /var/lib/postgresql/data:rw,size=700m "docker.io/library/${POSTGRES:-postgres:16}" \
    -c fsync=off -c max_connections=200 -c max_wal_size=96MB -c min_wal_size=32MB \
    -c autovacuum_naptime=1 > /dev/null
# It starts twice, and only listens to others the second time.
tries=0
until podman exec "$name" psql -h 127.0.0.1 -U me -d postgres -c 'select 1' > /dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 120 ] || { podman logs "$name"; exit 1; }
    sleep 0.5
done

export CNS_POSTGRES="postgres://me:secret@$(podman port "$name" 5432/tcp)"
export CNS_PSQL="podman exec -i $name psql -U me"
cargo test -p cns-cli --test postgres --test native_postgres --test checked_servers --test simulated_servers -- "$@"
