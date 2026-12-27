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
docker run --network "$network" --name "$network-pg" --network-alias pg --network-alias pg-other -d -e POSTGRES_PASSWORD=fixture -e POSTGRES_DB=test postgres:17 >/dev/null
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
sh tests/sql-prompt-fixtures.sh "$network-pg" "$network-my"
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-prompts.ts
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-addresses.ts
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-database-env.ts
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-servers.ts
docker run --rm --network "$network" "$image_prefix:dev" bun tests/sql-hub.ts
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
if echo "$url&sslmode=verify-full" | r sql profile add --profile mismatch >"$HOME/setup" 2>"$HOME/error"; then exit 1; else test "$?" = 2; fi
grep -q "Hostname/IP does not match" "$HOME/error"
echo "Trusted MySQL CA and host mismatch checks passed"
'
# Enable TLS after the plaintext-only fixture tests. Only the public CA
# leaves PostgreSQL's disposable data volume.
docker exec -u postgres "$network-pg" sh -ec '
cd "$PGDATA"
openssl req -new -x509 -nodes -days 1 -newkey rsa:2048 -subj /CN=TestCA -keyout ca.key -out ca.crt 2>/dev/null
openssl req -new -nodes -newkey rsa:2048 -subj /CN=pg -keyout server.key -out server.csr 2>/dev/null
printf "subjectAltName=DNS:pg\nbasicConstraints=CA:FALSE\n" > extensions
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 1 -extfile extensions -out server.crt 2>/dev/null
chmod 600 server.key
psql -d test -v ON_ERROR_STOP=1 -c "ALTER SYSTEM SET ssl TO on" -c "SELECT pg_reload_conf()"
for i in $(seq 1 100); do
  if [ "$(psql -d test -Atc "SHOW ssl")" = on ]; then exit 0; fi
  sleep .1
done
exit 1
'
docker exec "$network-pg" sh -ec 'cat "$PGDATA/ca.crt"' |
  docker run --rm -i --network "$network" "$image_prefix:dev" bun tests/postgres-tls.ts
