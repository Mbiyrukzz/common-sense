#!/bin/sh
# Starts a server with MySQL, and runs the tests that need one. Arguments are for the tests, as in
# `tests/mysql/run.sh transfers`.
#
# This needs podman. The server is gone afterwards, with all it had. `MYSQL` says which one it is.
set -eu
cd "$(dirname "$0")/../.."
name="cns-mysql-$$"
trap 'podman rm -f "$name" > /dev/null 2>&1 || true' EXIT
trap 'exit 1' INT TERM

# Everything is in memory, and only for this computer.
podman run -d --name "$name" -p 127.0.0.1::3306 \
    -e MYSQL_ROOT_PASSWORD=secret -e MYSQL_USER=me -e MYSQL_PASSWORD=secret \
    --tmpfs /var/lib/mysql:rw,size=700m "docker.io/library/${MYSQL:-mysql:8.4}" \
    --skip-log-bin --innodb-flush-log-at-trx-commit=0 --innodb-doublewrite=OFF \
    --innodb-buffer-pool-size=64M --innodb-redo-log-capacity=32M \
    --performance-schema-instrument='%=OFF' --max-connections=200 --mysqlx=OFF > /dev/null
# It starts twice, and only listens to others the second time.
tries=0
until podman exec -e MYSQL_PWD=secret "$name" mysql -h 127.0.0.1 -u me -e 'select 1' > /dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 240 ] || { podman logs "$name"; exit 1; }
    sleep 0.5
done

export CNS_MYSQL="mysql://me:secret@$(podman port "$name" 3306/tcp)"
export CNS_MYSQL_CLIENT="podman exec -i -e MYSQL_PWD=secret $name mysql -u root"
cargo test -p cns-cli --test mysql --test native_mysql --test checked_servers --test simulated_servers -- "$@"
