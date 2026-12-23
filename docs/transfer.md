# Incremental music copy

Run from the project directory with Python 3.9+ on macOS or Linux. Use the same
`tools/transfer.py` on both ends. Choose a dedicated music folder and a private,
receiver-owned destination on a filesystem supporting hard links. Use physical
paths without symlink components or `..`. The destination's parent must exist.

## Preview, sample, repeat

Set `SOURCE` to the local folder and `DEST` to the destination path on the
receiving system. Preview reads local files only. It never starts a transport
and cannot predict how many files already exist remotely.

```sh
python3 tools/transfer.py "$SOURCE" --max-tracks 12
python3 tools/transfer.py "$SOURCE"
```

For copy, replace `PRIVATE_PIPE` with the existing private transport executable
and its required arguments. It must run the receiver in the remote project
directory with binary, bidirectional stdin/stdout, no terminal and no banners.
The receiver command is `python3 tools/transfer.py receive DEST`. The sender
passes everything after `--` as an argument vector without invoking a shell.
Use a trusted transport that preserves argument boundaries, including spaces.

```sh
python3 tools/transfer.py "$SOURCE" --max-tracks 12 --copy -- PRIVATE_PIPE python3 tools/transfer.py receive "$DEST"
python3 tools/transfer.py "$SOURCE" --copy -- PRIVATE_PIPE python3 tools/transfer.py receive "$DEST"
```

Run the second copy command again after new downloads finish. The transfer is
one-way and additive. Removing or renaming a source never removes the old
destination. A different file at the same relative path stays a conflict until
you resolve it separately. There is no overwrite option.

## Selection

- The sample allocates tracks round-robin across alphabetically sorted audio
  extensions, then spaces the picks across sorted paths within each format.
  A fixed tree of eligible files gives the same selection each time.
- Audio extensions are `aac aif aiff alac ape dff dsf flac m4a m4b mka mp3 mpc
  oga ogg opus wav wma wv`. Matching ignores case.
- Selected track folders include adjacent JPG, JPEG, PNG, WebP and CUE files
  plus LRC lyrics matching selected track stems. All images in those folders
  qualify, so keep unrelated pictures outside the music tree. Sidecars do
  not consume track slots.
- Empty files and files modified in the past 60 seconds are deferred. Use
  a separate download directory or temporary extension until downloads finish.
  A paused writer or a downloader that backdates files can defeat an age check.
- Only single-link regular files qualify. The scanner excludes links, reported
  reparse points, nested devices, special files, hidden names, path separators
  inside components, control characters, device names, suspicious extensions,
  executable permission bits and common executable headers. These are filters,
  not media validation. Use a trusted source. A network mount must itself block
  server-side link or junction traversal if it hides that information.
- The scan reads candidate headers and keeps file metadata in memory. A sample
  bounds the selected tracks, not the scan. Every copy run hashes selected
  sources and same-size destination candidates, even on an unchanged library.

## Integrity and recovery

The private pipe supplies authentication and confidentiality. It carries
relative path components, sizes and SHA-256 digests. File bodies travel only
when the destination is missing. Each side opens path components relative to
directory descriptors without following symlinks. Keep both trees under trusted
local control while copying.

The sender checks file identity, size and timestamps before and after reading.
The receiver writes a private temporary file in the destination directory,
requires a final sender confirmation, flushes and rereads it to verify SHA-256,
then atomically links it to the requested name without replacing anything.
Only file bytes and relative layout are copied. Source permissions, extended
attributes and filesystem timestamps stay local.

A disconnect before confirmation discards the unfinished stage on EOF. Earlier
files and newly created directories may remain. If an acknowledgement was lost,
repeat the command. An already published identical file will be skipped. A
machine crash or forced kill can leave a hidden staging file. Never use a
shared writable destination or rely on this tool for backups of overwritten
versions.

## Reading the result

The sender prints one aggregate JSON object. `tracks`, `sidecars` and
`selected_bytes` describe selection. `excluded` counts rejected entries and
`deferred` counts unsettled candidates. `copied` and `copied_bytes` count
acknowledged new files. `skipped` counts identical destinations. `conflicts`
counts occupied paths that could not be accepted. `errors` covers scan,
transport, verification and protocol failures. Counts may be partial on
failure. Transport stderr is suppressed to avoid exposing private paths.

Exit status 0 means no errors or conflicts, even if some candidates were
deferred. Status 1 means errors or conflicts. Status 2 means invalid usage.
A changed source or unsafe parent can stop a run. Retry after the tree settles.

Run the isolated local tests with `python3 -B -m unittest -v tests.test_transfer`.
