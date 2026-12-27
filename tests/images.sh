# Shared by the Docker verification scripts. Each invocation owns only its
# temporary tags. Never prune the daemon or replace a developer's image.
image_prefix="agentio-check-$(date +%s)-$$"
test_images=
build_test_image() {
  test_tag="$image_prefix:$1"
  if docker image inspect "$test_tag" >/dev/null 2>&1; then
    echo "Test image already exists: $test_tag" >&2
    exit 1
  fi
  test_images="$test_tag $test_images"
  test_target=$1
  shift
  docker build -f Dockerfile --target "$test_target" -t "$test_tag" "$@" .
}

drop_test_image() {
  docker image rm "$image_prefix:$1" >/dev/null
}

cleanup_test_images() {
  for tag in $test_images; do
    if docker image inspect "$tag" >/dev/null 2>&1; then
      docker image rm "$tag" >/dev/null || echo "Could not remove $tag" >&2
    fi
  done
}

check_vault_handoff() (
  volume=$(docker volume create)
  trap 'docker volume rm "$volume" >/dev/null' EXIT
  trap 'exit 1' HUP INT TERM
  for stage in seed upgrade rollback; do
    target=reference
    if [ "$stage" = upgrade ]; then target=standalone; fi
    docker run --rm --network none --volume "$volume:/tmp/handoff" --entrypoint sh \
      "$image_prefix:$target" -ec "$(cat tests/vault-handoff.sh)" sh "$stage"
  done
)
