#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE="disposable desktop registration test"
cd "$HOME"
case "$(uname -m)" in aarch64) arch=arm64;; x86_64) arch=x64;; *) exit 1;; esac
cli=${2:-/dist/agentio-linux-$arch}
"$cli" vault init --no-migrate
check() {
  expected=$1
  shift
  if printf 'http://localhost/?error=access_denied\n' |
    env "$@" "$cli" profile add "$service" --no-browser --profile demo >out 2>&1; then
    exit 1
  fi
  if grep -Fq -- '-secret' out; then exit 1; fi
  grep -Fq "$expected" out || { cat out >&2; exit 1; }
  case "$expected" in
    client_id=*) grep -q 'access_denied' out ;;
    *) if grep -q 'client_id=' out; then exit 1; fi ;;
  esac
}
for service in gmail gcal gchat gdrive gdocs gsheets gslides gscript gtasks github jira confluence; do
  case "$service" in
    github) provider=GITHUB ;;
    jira|confluence) provider=ATLASSIAN ;;
    *) provider=GOOGLE ;;
  esac
  id="AGENTIO_${provider}_CLIENT_ID"
  secret="AGENTIO_${provider}_CLIENT_SECRET"
  if [ "$1" = bundled ]; then
    check "client_id=fixture-$provider-id"
  else
    check "Set $id"
  fi
  check "client_id=override-id" "$id=override-id" "$secret=override-secret"
  check "Set $id" "$secret=override-secret"
  check "Set $secret" "$id=override-id"
done
echo "Desktop OAuth registrations and override checks passed ($1)"
