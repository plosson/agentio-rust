#!/bin/sh
# Run both CLIs and daemons in a loopback-only network namespace shared
# with the official Python SDK server. No ports or host directories are used.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
cleanup_sdk() {
  if [ -n "${server:-}" ]; then docker rm -fv "$server" >/dev/null || true; fi
  cleanup_test_images
}
trap cleanup_sdk EXIT
trap 'exit 1' HUP INT TERM
build_test_image cli-comparison
test_images="$test_images $image_prefix:mcp-python"
docker build -t "$image_prefix:mcp-python" - <<DOCKER
FROM $image_prefix:cli-comparison AS clients
FROM python:3.13-slim-bookworm
RUN pip install --no-cache-dir mcp==1.30.0
COPY --from=clients /usr/local/bin/bun /usr/local/bin/bun
COPY --from=clients /work /work
WORKDIR /work/rust
DOCKER
for mode in sse json; do
  echo "Testing Python MCP transport $mode"
  server=$(docker run --network none -d "$image_prefix:mcp-python" python -c "$(cat tests/mcp-server.py)" "$mode")
  docker exec "$server" python -c '
import socket, time
for attempt in range(60):
    try:
        with socket.create_connection(("127.0.0.1", 8181), timeout=1):
            break
    except OSError:
        if attempt == 59: raise
        time.sleep(0.25)'
  docker run --rm -i --network "container:$server" "$image_prefix:cli-comparison" timeout 180 bun - <tests/mcp-server.ts
  if [ "$mode" = sse ]; then
    docker exec -i "$server" timeout 120 python - <tests/mcp-client.py
  fi
  docker rm -fv "$server" >/dev/null
  server=
done
