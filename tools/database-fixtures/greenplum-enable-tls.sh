#!/bin/sh
# Only the disposable pinned Greenplum coordinator; no host trust modifications.
set -eu
container=${1:?Pass disposable container name}
cert_dir=${2:?Pass generated disposable certificate directory}
case "$container" in rustable-greenplum-*-greenplum-1) ;; *) echo 'Unexpected fixture container' >&2; exit 1 ;; esac
docker cp "$cert_dir/server.pem" "$container:/tmp/rustable-server.pem"
docker cp "$cert_dir/server-key.pem" "$container:/tmp/rustable-server-key.pem"
docker exec -u root "$container" sh -c 'install -o gpadmin -g gpadmin -m 600 /tmp/rustable-server-key.pem /data/master/gpseg-1/server.key; install -o gpadmin -g gpadmin -m 644 /tmp/rustable-server.pem /data/master/gpseg-1/server.crt'
docker exec -u gpadmin "$container" bash -lc 'source /usr/local/greenplum-db/greenplum_path.sh; printf "\nssl=on\nssl_cert_file=\x27server.crt\x27\nssl_key_file=\x27server.key\x27\n" >> /data/master/gpseg-1/postgresql.conf; gpstop -ar -d /data/master/gpseg-1'
