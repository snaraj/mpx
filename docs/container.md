# Offline OCI packaging

The supported builder is a trusted Debian-family Linux machine with the distribution's Python 3.12 interpreter, SQLite FTS5, ldd and dpkg-query. Use the installed interpreter and a non-root account. No image layer comes from a remote registry. The builder copies an explicit MPX module list, the transfer utility, package-owned Python source and required runtime library files. It creates a local OCI archive, not a Docker daemon build. Do not redistribute the archive. Reassess the distribution notices, dependency security and licensing before any external publishing.

Use a fresh directory containing the reviewed source at the exact revision. A revision label alone does not prove provenance. Compare the delivered source with its local signed tree first.

```sh
umask 077
/usr/bin/python3 -I -B packaging/build.py "$ARCHIVE" "$REVISION"
```

On the supported ARM64 builder, run
`/usr/bin/python3 -IB packaging/verify.py "$ARCHIVE" "$REVISION" source.tar "$SOURCE_SHA256"`
before any import. Use the checksum from the trusted checkout. The verifier checks
the Git commit header, source contents, canonical OCI descriptor graph, config,
entry points, platform, layer bytes, file modes and package owners. It records
file hashes, versions and any missing package notices beside the archive in a
private inventory. The installed OS and tools remain trusted inputs. This is
not an independent audit of the distribution or a license to redistribute.
The [combined gate](ci.md) invokes verification before its isolated smoke test.
Use a fresh staging directory per run, including when retrying after a failure.

Use a new archive path. The builder prints the expected manifest reference. Import using the node's authorized local runtime with digest registration. Confirm the reference and manifest digest from the runtime. Never substitute a tag, multi-platform index digest or config ID. The image is platform-specific. Rebuilding on a different distribution version may change the digest.

The default command starts the private workspace at `/var/lib/mpx`. The chart supplies an empty writable volume there. The remainder of the root filesystem is read-only. A trusted operator can use these commands inside the container via the existing private execution path.

| Command | Purpose |
|---|---|
| `python3 -m mpx.runtime check` | Check the local catalog, FTS index and playback database without creating missing files. |
| `python3 tools/transfer.py receive /var/lib/mpx/media` | Receive a small reviewed synthetic sample over the trusted binary pipe. |
| `python3 -m mpx.runtime scan` | Index the staged sample without modifying the media. |
| `python3 -m mpx.runtime serve` | Serve the existing player protocol on this connection's standard streams. |

Keep the image and archive private. No host credential, cluster credential, media folder or original recording is needed by the builder. This image deliberately omits FFmpeg and thumbnail tools. Validate native readers separately. See the [workload decision](threat-model.md) and [cluster guide](cluster.md).
