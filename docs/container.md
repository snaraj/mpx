# Building the private ARM64 image

The only regular file in the image layer is a statically linked Rust executable at `/app/mpx`. It runs as UID and GID 65532. No interpreter, shell, database engine, registry download or package installation is required inside the image. The builder needs a trusted ARM64 Linux host with Rust, a static linking toolchain and Python 3.12 for packaging and verification.

Use [signed delivery](ci.md) for promotion. On an isolated build host the individual build and validation commands are

```sh
/usr/bin/python3 -IB packaging/build.py image.tar "$REVISION"
/usr/bin/python3 -IB packaging/verify.py image.tar "$REVISION" source.tar "$SOURCE_SHA256"
```

Use a fresh staging directory with the exact Git archive and authenticated checksum. The verifier checks the source inputs, compiler dependencies, static ELF structure, rebuilt program, image configuration, digest and layer inventory. Keep the archive and toolchain evidence private. Retain the previous verified digest for recovery.

| Inside the running image | Purpose |
|---|---|
| `/app/mpx` | Start the resident process and index the mounted collection. |
| `/app/mpx health` | Check the live process and catalog through its private socket. |
| `/app/mpx check` | Load the catalog and verify the root without creating a missing catalog. |
| `/app/mpx scan` | Publish a replacement catalog after an external import. |
| `/app/mpx proxy` | Connect one authorized input/output stream to the resident process. |
| `/app/mpx serve` | Run a standalone session over standard input/output. |

Stage media through the separately authorized [transfer workflow](transfer.md). Keep the library mount read-only. Tests on a disposable task check confinement, normal shutdown, missing-state handling and agreement between direct and proxied searches. See [cluster operation](cluster.md) and the [workload decision](threat-model.md).
