#!/bin/sh
# Orchestration only. The CLI and both disposable databases run inside Docker.
set -eu
cd "$(dirname "$0")/.."
. ./tests/images.sh
network="agentio-sql-tests-$$"
cleanup() {
  docker rm -fv "$network-pg" "$network-my" >/dev/null 2>&1 || true
  docker network rm "$network" >/dev/null 2>&1 || true
  cleanup_test_images
}
trap cleanup_test_images EXIT
trap 'exit 1' HUP INT TERM
build_test_image dev
docker network create --internal "$network" >/dev/null
trap cleanup EXIT
docker run --network "$network" --name "$network-pg" --network-alias pg -d -e POSTGRES_PASSWORD=fixture -e POSTGRES_DB=test postgres:17 >/dev/null
docker run --network "$network" --name "$network-my" --network-alias my -d -e MYSQL_ROOT_PASSWORD=fixture -e MYSQL_DATABASE=test -e MYSQL_USER=demo -e MYSQL_PASSWORD=fixture mysql:8.4 >/dev/null
for i in $(seq 1 90); do
  if docker exec "$network-pg" pg_isready -h 127.0.0.1 >/dev/null 2>&1 &&
     docker exec "$network-my" mysqladmin ping --host=127.0.0.1 --silent >/dev/null 2>&1; then break; fi
  sleep 1
done
docker run --rm --network "$network" "$image_prefix:dev" sh -ec '
export HOME="$(mktemp -d)" AGENTIO_PASSPHRASE="docker database fixture password"
export AGENTIO_HOME="$HOME/config"
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate
for name in postgres mysql; do
  case "$name" in
    postgres) url=postgres://postgres:fixture@pg:5432/test ;;
    mysql) url=mysql://demo:fixture@my:3306/test ;;
  esac
  echo "$url" | r sql profile add --profile "$name"
  q() { r sql query --profile "$name" "$1"; }
  q "CREATE TABLE records (id INTEGER PRIMARY KEY)" >/dev/null
  q "INSERT INTO records VALUES (1)" >/dev/null
  r sql profile update --profile "$name" --read-only
  if q "INSERT INTO records VALUES (2)"; then exit 1; fi
  if q "UPDATE records SET id=2"; then exit 1; else [ $? = 5 ]; fi
  if q "SELECT 1; INSERT INTO records VALUES (2)"; then exit 1; else [ $? = 2 ]; fi
  q "SELECT id FROM records" > "$HOME/out"
  grep -q "\"id\": 1" "$HOME/out"
  if grep -q "\"id\": 2" "$HOME/out"; then exit 1; fi
  echo "$name read and write policy checks passed"
done
'
docker exec "$network-pg" psql -U postgres -d test -v ON_ERROR_STOP=1 \
  -c "CREATE DATABASE localtime_test" \
  -c "ALTER DATABASE localtime_test SET TimeZone TO 'Asia/Kathmandu'"
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-servers.ts
# Check both verifier modes with the fixture's public CA. Its generated
# server certificate does not identify the Docker network alias "my".
docker exec "$network-my" cat /var/lib/mysql/ca.pem | docker run --rm -i --network "$network" "$image_prefix:dev" sh -ec '
export HOME="$(mktemp -d)" AGENTIO_PASSPHRASE="docker database fixture password"
export AGENTIO_HOME="$HOME/config"
cat > "$HOME/ca.pem"
test -s "$HOME/ca.pem"
r() { ./target/release/agentio "$@"; }
r vault init --no-migrate
url="mysql://demo:fixture@my:3306/test?ssl-ca=$HOME/ca.pem"
echo "$url&ssl_mode=verify_ca" | r sql profile add --profile trusted >"$HOME/setup"
r sql query --profile trusted "SHOW SESSION STATUS LIKE \"Ssl_version\"" > "$HOME/output"
grep -q TLSv "$HOME/output"
if echo "$url&sslmode=verify-full" | r sql profile add --profile mismatch >"$HOME/setup"; then exit 1; else test "$?" = 2; fi
echo "Trusted MySQL CA and host mismatch checks passed"
'
