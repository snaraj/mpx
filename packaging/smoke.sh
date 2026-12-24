#!/bin/sh
# Run only in a new private ARM64 staging directory. The image has no shell.
set -eu
umask 077
revision=$1
checksum=$2
test ! -e smoke.ok && test ! -L smoke.ok || exit 1
test -f image.tar && test ! -L image.tar || exit 1
archive=$(sha256sum image.tar)
archive=${archive%% *}
printf '%s\n' "$archive" | grep -Eq '^[a-f0-9]{64}$'
ref=$(/usr/bin/python3 -IB packaging/verify.py image.tar "$revision" source.tar "$checksum")
printf '%s\n' "$ref" | grep -Eq '^localhost/mpx@sha256:[a-f0-9]{64}$'
digest=${ref#*@}
printf 'Verified image %s\n' "$ref"
printf '%s  image.tar\n' "$archive" | sha256sum --check --status

dev() {
  sudo -n timeout -k 3 15 ctr -n mpx-dev "$@" 2>/dev/null
}
present() {
  dev images ls | awk -v tag="$1" -v d="$digest" '$1==tag && $3==d {found=1} END{exit !found}'
}
dev images import --digests --local image.tar >/dev/null
name="localhost/mpx:$revision"
present "$name"
if ! present "$ref"; then
  dev images tag "$name" "$ref" >/dev/null
fi
present "$ref"

task="mpx-smoke-$$"
client() {
  dev tasks exec --exec-id "probe-$phase-$1" "$task" /app/mpx "$1"
}
cleanup() {
  dev tasks kill --signal SIGKILL "$task" >/dev/null || :
  wait "$runner" || :
}
trap 'exit 1' HUP INT TERM
set --
for cap in AUDIT_WRITE CHOWN DAC_OVERRIDE FOWNER FSETID KILL MKNOD NET_BIND_SERVICE NET_RAW SETGID SETPCAP SETUID SYS_CHROOT SETFCAP; do
  set -- "$@" --cap-drop "CAP_$cap"
done

# Let the image entrypoint initialize a blank tmpfs with the retained volume permissions.
# Keep ctr attached so its exit code proves PID 1 shut down cleanly.
sudo -n timeout -k 5 120 ctr -n mpx-dev run --rm --read-only --user 65532:65532 \
  --seccomp --memory-limit 268435456 --cpus 0.5 "$@" \
  --mount type=tmpfs,src=tmpfs,dst=/var/lib/mpx,options=nosuid:nodev:noexec:size=32m:uid=65532:gid=65532:mode=2770 \
  --mount type=tmpfs,src=tmpfs,dst=/tmp,options=nosuid:nodev:noexec:size=16m:gid=65532:mode=3777 \
  "$ref" "$task" </dev/null >/dev/null 2>&1 &
runner=$!
trap cleanup EXIT
attempt=0
phase=boot-0
until client health </dev/null >/dev/null; do
  attempt=$((attempt + 1))
  phase=boot-$attempt
  test "$attempt" -lt 30 && kill -0 "$runner" || exit 1
  sleep 0.2
done
pid=$(dev tasks ls | awk -v t="$task" '$1==t && $2~/^[0-9]+$/ && $3=="RUNNING" {print $2}')
case "$pid" in ''|*[!0-9]*) exit 1 ;; esac
sudo -n cat "/proc/$pid/status" 2>/dev/null | awk '
  $1=="Uid:" && $2==65532 && $3==65532 {u=1}
  $1=="Gid:" && $2==65532 && $3==65532 {g=1}
  $1=="CapEff:" && $2~/^0+$/ {c=1}
  $1=="Seccomp:" && $2==2 {s=1}
  END {exit !(u && g && c && s)}'
root="/proc/$pid/root"
state="$root/var/lib/mpx"
test "$(sudo -n stat -c %a "$root/tmp" 2>/dev/null)" = 3777
scope=$(printf /var/lib/mpx | sha256sum | cut -c 1-24)
socket_dir="$root/tmp/mpx-65532-$scope"
test "$(sudo -n stat -c '%u:%a' "$socket_dir" 2>/dev/null)" = 65532:2700
test "$(sudo -n stat -c '%u:%a' "$socket_dir/player.sock" 2>/dev/null)" = 65532:600
sudo -n test -S "$socket_dir/player.sock" 2>/dev/null
test "$(sudo -n stat -f -c %T "$state" 2>/dev/null)" = tmpfs
sudo -n test ! -L "$state/library.mpx" 2>/dev/null
sudo -n test -s "$state/library.mpx" 2>/dev/null
sudo -n test ! -e "$state/absent" 2>/dev/null
sudo -n test ! -e "$state/catalog.sqlite" 2>/dev/null
sudo -n test ! -e "$state/transport.sqlite" 2>/dev/null
client check </dev/null >/dev/null
request='{"op":"search","after":9223372036854775807,"limit":1}'
expected='{"ok":true,"result":{"items":[],"next":null}}'
direct=$(printf '%s\n' "$request" | client serve)
test "$direct" = "$expected"
proxied=$(printf '%s\n' "$request" | client proxy)
test "$proxied" = "$direct"

# Only the disposable task's tmpfs is touched. A lost initialized catalog must
# not silently be recreated by check, health, serve, or scan.
phase=missing
sudo -n mv -nT "$state/library.mpx" "$state/absent" 2>/dev/null
for action in check health serve scan; do
  if client "$action" </dev/null >/dev/null; then exit 1; else test "$?" -eq 1; fi
done
sudo -n test ! -e "$state/library.mpx" 2>/dev/null
phase=restored
sudo -n mv -nT "$state/absent" "$state/library.mpx" 2>/dev/null
client scan </dev/null >/dev/null
client check </dev/null >/dev/null
client health </dev/null >/dev/null
dev tasks kill --signal SIGTERM "$task" >/dev/null
wait "$runner"
trap - EXIT HUP INT TERM
printf '%s  image.tar\n' "$archive" | sha256sum --check --status
# Promotion requires the same revision, signed input tar, image tar and digest.
(set -C; printf '%s\n' "$revision" "$checksum" "$archive" "$ref" > smoke.ok)
echo MPX_CONTAINER_OK
