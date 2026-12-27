#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
server=elasticsearch:8.17.3
network="$image_prefix-elastic"
cleanup() {
  if [ -n "${container_id:-}" ]; then docker rm -fv "$container_id" >/dev/null; fi
  if [ -n "${network_id:-}" ]; then docker network rm "$network_id" >/dev/null; fi
  if [ -n "${pulled:-}" ]; then docker image rm "$server" >/dev/null; fi
  cleanup_test_images
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
build_test_image dev
if ! docker image inspect "$server" >/dev/null 2>&1; then
  docker pull "$server"
  pulled=1
fi
network_id=$(docker network create --internal "$network")
export ELASTIC_PASSWORD="fixture-$image_prefix"
container_id=$(docker run -d --network "$network" --network-alias elastic \
  -e ELASTIC_PASSWORD -e discovery.type=single-node -e node.store.allow_mmap=false \
  -e xpack.security.enabled=true -e xpack.security.authc.api_key.enabled=true \
  -e xpack.security.http.ssl.enabled=false -e xpack.security.autoconfiguration.enabled=false \
  -e ingest.geoip.downloader.enabled=false -e xpack.ml.enabled=false \
  -e 'ES_JAVA_OPTS=-Xms512m -Xmx512m' "$server")
docker run --rm --network "$network" -e ELASTIC_PASSWORD "$image_prefix:dev" bun tests/elastic-server.ts
