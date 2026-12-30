# Gallery delivery

The desktop app and desktop browser player use prepared previews when the
native catalog offers them. They still request original artwork for the selected
album and downloads. Older servers can use the existing per-cover path.
To prepare faster album grids, run the optional host
tool after an index refresh as the catalog owner, outside the server image.

```sh
python3 -IB tools/preview.py /absolute/path/to/catalog
```

Use a trusted host with an existing Pillow installation, a private catalog,
no network access for the job and a memory limit suitable for image decoding.
The tool only accepts validated JPEG and PNG source files up to 8 MiB. It
writes replaceable private files in `sleeves-v1`, leaving original art and
audio alone. Keep this cache outside backups. It can be rebuilt by rerunning
the command. A single writer enforces a 512 MiB disk budget. Full caches skip
new derivatives and keep existing files. No automatic deletion occurs.
For tagged RGB photos and RGB or palette PNGs, use a Pillow build with
ImageCms. The tool converts bounded previews to sRGB using relative
colorimetric intent before compositing transparency over white. Untagged
images keep the usual RGB interpretation. Missing color management or
an invalid or unsupported embedded profile skips that cover. Check the
reported skip count and the original before relying on a prepared image.

Update the producer, native reader and desktop player together. Rerun the
command after upgrading. Older previews may contain unconverted colors.
The revised reader ignores the old checksums and the updated player
replaces older browser thumbnails as needed. The gallery checks for
`sRGB-1` in the `conversion` field of each contact sheet and grid reply.
With an older server or a full cache it can fall back to the original artwork.
No manual cache purge is needed.

The server never starts an image decoder. Portable installations without
precomputed images retain the browser thumbnail fallback.

An initial native search can request a contact sheet for the first 240
releases, examining at most 8,192 rows and reading at most 4 MiB of row data. A matching client generation skips
this projection. The 96-pixel placeholders are for immediate recognition
while scrolling. They never become a saved copy or an actionable track.
Full grid images have up to 448 pixels on their longest edge. A batch
contains up to 512 KiB of compressed grid images before base64. A partial
batch reports how many keys were considered so the rest can be retried.
A missing, damaged or obsolete derivative falls back to normal artwork
loading. The browser accepts 1 to 24 artwork hashes in a batch from the
current player origin. Only live catalog hashes are eligible. Each checksum covers the
conversion version, original digest, tier and actual JPEG. This detects accidental
corruption and swaps within the private cache. It cannot authenticate a
malicious catalog owner.

## Reproduce a cold and warm run

Use the same catalog generation, viewport, device, build settings and
transport. Start an isolated WebKit profile without display records and
start the timer at document navigation. At every animation frame count
decoded grid images, recording the times for the first image, a complete
preview window and the complete final-resolution window separately.
Record search completion, missing images during a fixed fast scroll, full
cover requests and actual transfer bytes. Reload using the same profile to
measure persisted reuse. Never count a placeholder as a final-resolution
image or treat transfer reduction as elapsed speedup. Skip offline media
and private metadata when sharing results.
