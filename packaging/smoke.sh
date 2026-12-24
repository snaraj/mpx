#!/bin/sh
# Run from an isolated ARM64 staging directory as a trusted, non-root operator.
set -eu
revision=$1
checksum=$2
ref=$(/usr/bin/python3 -IB packaging/verify.py image.tar "$revision" source.tar "$checksum")
printf '%s\n' "$ref" | grep -Eq '^localhost/mpx@sha256:[a-f0-9]{64}$'
digest=${ref#*@}
printf 'Verified image %s\n' "$ref"
sudo -n ctr -n mpx-dev images import --digests --local image.tar >/dev/null 2>&1 || { echo import-failed; exit 1; }
name="localhost/mpx:$revision"
sudo -n ctr -n mpx-dev images ls | awk -v tag="$name" -v d="$digest" '$1==tag && $3==d {found=1}END{exit !found}'
if ! sudo -n ctr -n mpx-dev images ls -q | grep -Fx "$ref" >/dev/null; then
 sudo -n ctr -n mpx-dev images tag "$name" "$ref"
fi
sudo -n ctr -n mpx-dev images ls | awk -v tag="$ref" -v d="$digest" '$1==tag && $3==d {found=1}END{exit !found}'
set --
for cap in AUDIT_WRITE CHOWN DAC_OVERRIDE FOWNER FSETID KILL MKNOD NET_BIND_SERVICE NET_RAW SETGID SETPCAP SETUID SYS_CHROOT SETFCAP; do set -- "$@" --cap-drop "CAP_$cap"; done
sudo -n ctr -n mpx-dev run --rm --read-only --user 65532:65532 --seccomp --memory-limit 268435456 --cpus 0.5 "$@" --mount type=tmpfs,src=tmpfs,dst=/var/lib/mpx,options=nosuid:nodev:noexec:size=32m:mode=1777 --mount type=tmpfs,src=tmpfs,dst=/tmp,options=nosuid:nodev:noexec:size=16m:mode=1777 "$ref" "mpx-smoke-$$" /usr/bin/python3 -B -c 'import pathlib,os,subprocess
from mpx.runtime import run
assert os.geteuid()==65532
assert int(next(l for l in pathlib.Path("/proc/self/status").read_text().splitlines() if l.startswith("CapEff:")).split()[1],16)==0
p=pathlib.Path("/var/lib/mpx")
assert run("init",p)==0 and run("check",p)==0
(p/"transport.sqlite").rename(p/"absent")
assert run("check",p)==1 and run("serve",p)==1
(p/"absent").rename(p/"transport.sqlite")
assert run("check",p)==0
out=subprocess.check_output(["/usr/bin/python3","-m","mpx.runtime","serve"],input=b"{\"op\":\"search\"}\n")
assert b"\"ok\":true" in out
import time
server=subprocess.Popen(["/usr/bin/python3","-m","mpx.runtime"])
try:
    for _ in range(50):
        if server.poll() is not None: raise RuntimeError("daemon quit")
        if run("health",p)==0: break
        time.sleep(.1)
    else: raise RuntimeError("daemon unavailable")
    received=subprocess.check_output(["/usr/bin/python3","-m","mpx.runtime","proxy"],
        input=b"{\"op\":\"search\"}\n",timeout=10)
    assert received == out
finally:
    server.terminate()
    assert server.wait(timeout=10)==0
print("MPX_CONTAINER_OK")'
