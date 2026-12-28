#!/bin/sh
# The server and both clients share an internal network with no published ports.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
server=ghcr.io/alexta69/metube@sha256:15d846d0d1f1aefc49f8b8e1f975023bd5701a1c9d3e2c45c6005f26196232df
cleanup_metube() {
  if [ -n "${container_id:-}" ]; then docker rm -fv "$container_id" >/dev/null; fi
  if [ -n "${network_id:-}" ]; then docker network rm "$network_id" >/dev/null; fi
  if [ -n "${pulled:-}" ]; then docker image rm "$server" >/dev/null; fi
  cleanup_test_images
}
trap cleanup_metube EXIT
trap 'exit 1' HUP INT TERM
build_test_image cli-comparison
if ! docker image inspect "$server" >/dev/null 2>&1; then
  docker pull "$server"
  pulled=1
fi
network_id=$(docker network create --internal "$image_prefix-metube")
# Allow only this disposable instance to load its own loopback video.
# "ask" removes the file only when the client explicitly requests it.
container_id=$(docker run -d --network "$network_id" --network-alias media-server \
  -e ALLOW_PRIVATE_ADDRESSES=true -e DELETE_FILE_ON_TRASHCAN=ask "$server")
docker exec "$container_id" sh -ec 'mkdir /tmp/media
ffmpeg -v error -f lavfi -i color=c=blue:s=96x64:r=10 -t 1 -an -c:v mpeg4 /tmp/media/clip.mp4
cp /tmp/media/clip.mp4 /tmp/media/second.mp4'
docker exec -d "$container_id" python3 -m http.server 8800 --bind 127.0.0.1 --directory /tmp/media
docker exec "$container_id" python3 -c '
import time, urllib.request
for port, path in [(8081, "version"), (8800, "clip.mp4")]:
    for attempt in range(60):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/{path}", timeout=2) as res:
                res.read()
            break
        except OSError:
            if attempt == 59: raise
            time.sleep(0.5)'
digest=$(docker exec "$container_id" sha256sum /tmp/media/clip.mp4)
docker run --rm -i --network "$network_id" -e MEDIA_SHA256="${digest%% *}" \
  "$image_prefix:cli-comparison" timeout 150 bun - <tests/metube-server.ts
clip=$(docker exec "$container_id" base64 /tmp/media/clip.mp4)
docker run --rm -i --network "$network_id" --network-alias media-source -e MEDIA_CLIP="$clip" \
  "$image_prefix:cli-comparison" timeout 150 bun - <tests/metube-queue.ts
docker exec "$container_id" sh -ec 'test ! -e /downloads/clip.mp4 && test ! -e /downloads/second.mp4 && test ! -e /downloads/queued.mp4 && test ! -e /downloads/cancel.mp4'
