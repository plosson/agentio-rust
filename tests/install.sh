#!/bin/sh
# Offline installer checks with a local release and a recording curl stand-in.
set -eu
[ -f /.dockerenv ] || exit 1
script=$PWD/scripts/install.sh
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
export HOME="$root/home directory" PATH="$root/tools:$PATH" assets="$root/assets"
mkdir -p "$root/tools" "$assets"
cat > "$root/tools/curl" <<'CURL'
#!/bin/sh
set -eu
[ "$1 $2 $3 $4 $5 $6 $7" = "-q --proto =https -fsSL --retry 2 -o" ]
[ "$9" = "https://github.com/plosson/agentio-rust/releases/latest/download/$8" ]
if [ "${interrupt:-}" = "$8" ]; then
    echo partial > "$8"
    exit 18
fi
cp "$assets/$8" "$8"
CURL
cat > "$root/tools/uname" <<'UNAME'
#!/bin/sh
case "$1" in -m) echo "$cpu" ;; -s) echo "${system:-Linux}" ;; esac
UNAME
chmod +x "$root/tools/"*
cd "$assets"
for cpu in x86_64 aarch64; do
    export cpu
    case "$cpu" in x86_64) arch=x64 ;; aarch64) arch=arm64 ;; esac
    cli=agentio-linux-$arch
    worker=agentio-session-linux-$arch
    manifest=SHA256SUMS-linux-$arch
    printf '%s\n' '#!/bin/sh' 'test "$1" = --version || exit 1' 'echo 3.61.1' > "$cli"
    cp "$cli" "$worker"
    sha256sum "$cli" "$worker" > "$manifest"
    sh "$script"
    bin=$HOME/.local/bin
    for name in agentio agentio-session; do
        test -x "$bin/$name"
        cmp "$bin/$name" "$name-linux-$arch"
    done
    if sh "$script"; then exit 1; fi
    rm "$bin/agentio" "$bin/agentio-session"
done
export AGENTIO_INSTALL_DIR="$HOME/custom bin"
bin=$AGENTIO_INSTALL_DIR
reject() {
    if sh "$script"; then echo "Unexpected installation" >&2; exit 1; fi
    test ! -e "$bin/agentio" && test ! -e "$bin/agentio-session" || exit 1
    test -z "$(find "$bin" -name '.agentio-install.*' -print)"
}
mkdir -p "$bin"
ln -s missing "$bin/agentio-session"
reject
test -L "$bin/agentio-session"
rm "$bin/agentio-session"
export interrupt="$worker"
reject
unset interrupt
printf 'echo 0\n' >> "$worker"
reject
sha256sum "$cli" "$worker" > "$manifest"
reject
cp "$cli" "$worker"
sha256sum "$cli" > "$manifest"
reject
sha256sum "$cli" "$worker" "$worker" > "$manifest"
reject
sha256sum "$cli" "$worker" > "$manifest"
# A competing installation claims the CLI name after the worker was linked.
cat > "$root/tools/ln" <<'LN'
#!/bin/sh
if [ "$3" = "$AGENTIO_INSTALL_DIR/agentio" ]; then echo existing > "$3"; fi
exec /bin/ln "$@"
LN
chmod +x "$root/tools/ln"
if sh "$script"; then exit 1; fi
test "$(cat "$bin/agentio")" = existing
test ! -e "$bin/agentio-session"
rm "$bin/agentio" "$root/tools/ln"
sh "$script"
test -x "$bin/agentio" && test -x "$bin/agentio-session"
cat > "$root/tools/cargo" <<'CARGO'
#!/bin/sh
set -eu
test "$*" = "install --locked --git https://github.com/plosson/agentio-rust.git agentio agentio-session"
touch "$assets/source-install"
CARGO
chmod +x "$root/tools/cargo"
system=Darwin sh "$script"
test -f "$assets/source-install"
echo 'Verified platform selection, paths, existing files, interrupted downloads, bad checksums and mismatched versions'
