# Only for the disposable database containers created by tests/servers.sh.
set -eu
docker exec -i "$1" psql -U postgres -d test -v ON_ERROR_STOP=1 <<'SQL'
CREATE ROLE "team@local" LOGIN PASSWORD 'fixture:/@?%+ #';
CREATE DATABASE "team #1" OWNER "team@local";
SQL
docker exec -i "$2" sh -ec 'MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql -u root' <<'SQL'
CREATE USER 'team@local'@'%' IDENTIFIED BY 'fixture:/@?%+ #';
CREATE DATABASE `team #1`;
GRANT SELECT ON `team #1`.* TO 'team@local'@'%';
SQL
# The first login for this new MySQL account requires a secure connection.
# Subsequent interactive clients use MySQL's cached authentication.
docker exec "$2" env MYSQL_PWD='fixture:/@?%+ #' mysql --ssl-mode=REQUIRED \
  -h 127.0.0.1 -u 'team@local' 'team #1' -e 'SELECT 1'
