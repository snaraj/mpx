"""Offline, optional JPEG cache for the native catalog. Run as its owner."""
import hashlib
import io
import os
import re
import secrets
import stat
import sys
import warnings

DIR = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY
NAME = re.compile(r"[0-9a-f]{64}")
TIERS = (("tiny", 96, 66, 8192), ("grid", 448, 86, 196608))


def read(fd, name, maximum):
    with os.fdopen(os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK,
                           dir_fd=fd), "rb") as stream:
        info = os.fstat(stream.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                or info.st_mode & 0o077 or info.st_nlink != 1
                or info.st_size > maximum):
            raise ValueError("unsafe file")
        data = stream.read(maximum + 1)
        if len(data) > maximum:
            raise ValueError("oversized")
        return data


def envelope(key, tier, data):
    # Older producers ignored embedded profiles. A matching source digest
    # alone cannot make those pixels safe to reuse.
    bound = b"MPX-sRGB-1\0" + key.encode() + tier.encode() + data
    return hashlib.sha256(bound).hexdigest().encode() + data


def valid(fd, key, tier, maximum):
    try:
        blob = read(fd, key + "." + tier, 64 + maximum)
    except FileNotFoundError:
        return False
    return blob[64:67] == b"\xff\xd8\xff" and blob == envelope(key, tier, blob[64:])


def publish(fd, name, data):
    tmp = "." + secrets.token_hex(16)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    out = os.open(tmp, flags, 0o600, dir_fd=fd)
    try:
        with os.fdopen(out, "wb") as stream:
            stream.write(data)
        os.replace(tmp, name, src_dir_fd=fd, dst_dir_fd=fd)
    finally:
        try:
            os.unlink(tmp, dir_fd=fd)
        except FileNotFoundError:
            pass


def color_managed(base, profile):
    # Only RGB input profiles can describe the RGB channels after decoding.
    if (not isinstance(profile, bytes) or not 128 <= len(profile) <= 1 << 20
            or int.from_bytes(profile[:4], "big") != len(profile)
            or profile[16:20] != b"RGB " or profile[36:40] != b"acsp"):
        raise ValueError("unsupported image profile")
    try:
        from PIL import ImageCms
    except ImportError:
        raise ValueError("color management unavailable") from None
    try:
        source = ImageCms.ImageCmsProfile(io.BytesIO(profile))
        return ImageCms.profileToProfile(base, source, ImageCms.createProfile("sRGB"),
                                         renderingIntent=1, outputMode="RGB")
    except (ImportError, OSError, ImageCms.PyCMSError):
        raise ValueError("unreadable image profile") from None


def render(raw, todo):
    from PIL import Image, ImageOps
    with warnings.catch_warnings():
        warnings.simplefilter("error", Image.DecompressionBombWarning)
        with Image.open(io.BytesIO(raw), formats=["JPEG", "PNG"]) as img:
            if img.width * img.height > 32_000_000 or max(img.size) > 16384:
                raise ValueError("dimensions")
            tagged = "icc_profile" in img.info
            if tagged and img.mode not in ("RGB", "RGBA", "P"):
                raise ValueError("unsupported image mode")
            img.draft("RGB", (448, 448))
            img.thumbnail((448, 448), Image.Resampling.LANCZOS)
            base = ImageOps.exif_transpose(img).convert("RGBA")
            flat = Image.new("RGB", base.size, "white")
            # Convert the bounded image once. Keep the source alpha for
            # compositing in sRGB and discard metadata on the fresh matte.
            pixels = color_managed(base, img.info["icc_profile"]) if tagged else base
            flat.paste(pixels, mask=base.getchannel("A"))
            for tier, edge, quality, limit in todo:
                out = flat.copy()
                out.thumbnail((edge, edge), Image.Resampling.LANCZOS)
                buf = io.BytesIO()
                out.save(buf, "JPEG", quality=quality)
                if buf.tell() <= limit:
                    yield tier, buf.getvalue()


def build():
    from PIL import Image
    import fcntl
    if os.geteuid() == 0:
        raise PermissionError("run as catalog owner")
    info = os.stat(".")
    if info.st_uid != os.geteuid() or info.st_mode & 7:
        raise PermissionError("catalog ownership")
    os.umask(0o077)
    try:
        os.mkdir("sleeves-v1", 0o700)
    except FileExistsError:
        pass
    src = os.open("art", DIR)
    try:
        dest = os.open("sleeves-v1", DIR)
        try:
            for fd in (src, dest):
                info = os.fstat(fd)
                if info.st_uid != os.geteuid() or info.st_mode & 0o077:
                    raise PermissionError("cache ownership")
            fcntl.flock(dest, fcntl.LOCK_EX | fcntl.LOCK_NB)
            # Derived artwork only. No deletion, even on a full cache.
            with os.scandir(dest) as cached:
                remaining = (512 << 20) - sum(e.stat(follow_symlinks=False).st_size
                                               for e in cached)
            counts = dict(covers=0, reused=0, skipped=0, tiny=0, grid=0, tiny_bytes=0,
                          grid_bytes=0, original_bytes=0)
            with os.scandir(src) as entries:
                for entry in entries:
                    key = entry.name
                    if not NAME.fullmatch(key) or not entry.is_file(follow_symlinks=False):
                        continue
                    counts["covers"] += 1
                    try:
                        todo = [t for t in TIERS if not valid(dest, key, t[0], t[-1])]
                        if not todo:
                            counts["reused"] += 1
                            continue
                        raw = read(src, key, 8 << 20)
                        if hashlib.sha256(raw).hexdigest() != key:
                            raise ValueError("checksum")
                        counts["original_bytes"] += len(raw)
                        made = 0
                        for tier, data in render(raw, todo):
                            blob = envelope(key, tier, data)
                            if len(blob) > remaining:
                                continue
                            publish(dest, key + "." + tier, blob)
                            remaining -= len(blob)
                            counts[tier] += 1
                            counts[tier + "_bytes"] += len(data)
                            made += 1
                        if made != len(todo):
                            counts["skipped"] += 1
                    except (ValueError, OSError, SyntaxError, Warning, OverflowError, IndexError,
                            Image.DecompressionBombError):
                        counts["skipped"] += 1
            os.fsync(dest)
            return counts
        finally:
            os.close(dest)
    finally:
        os.close(src)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        root = os.path.abspath(sys.argv[1])
        if os.path.realpath(root) != root:
            raise ValueError("catalog symlink")
        os.chdir(root)
    elif len(sys.argv) != 1:
        raise SystemExit("usage: preview.py [catalog]")
    print(build())
