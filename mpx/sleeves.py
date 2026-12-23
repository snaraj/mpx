"""Build small display derivatives from the index. Never write beside a source file."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile

BOUND = 384
MAX_BYTES = 768 * 1024


def thumbnailer():
    if shutil.which('gdk-pixbuf-thumbnailer') and shutil.which('prlimit'):
        return 'gdk'
    if shutil.which('magick'):
        return 'magick'
    return None


def render(tool, data, mime):
    if mime not in ('image/jpeg','image/png'):
        return None
    suffix = 'jpg' if mime == 'image/jpeg' else 'png'
    with tempfile.TemporaryDirectory(prefix='sleeve-') as tmp:
        original = Path(tmp) / ('input.'+suffix)
        preview = Path(tmp) / 'preview.png'
        original.write_bytes(data)
        if tool == 'gdk':
            cmd = ['prlimit','--as=402653184','--cpu=5','--fsize=1048576','--',
                   'gdk-pixbuf-thumbnailer','-s',str(BOUND),str(original),str(preview)]
        elif tool == 'magick':
            cmd = ['magick','-limit','memory','128MiB','-limit','map','128MiB',
                   '-limit','disk','0','-limit','thread','1','-limit','time','5',
                   '-limit','width','16384','-limit','height','16384',
                   f'{suffix}:{original}[0]','-auto-orient','-thumbnail',f'{BOUND}x{BOUND}>',
                   '-strip','-depth','8',str(preview)]
        else:
            return None
        result = subprocess.run(cmd,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                                stdin=subprocess.DEVNULL,timeout=8,check=False,
                                env={'PATH':os.environ['PATH'],'HOME':tmp,'TMPDIR':tmp,'LC_ALL':'C'})
        if result.returncode or not preview.is_file() or preview.stat().st_size > MAX_BYTES:
            return None
        raw = preview.read_bytes()
        if raw.startswith(b'\x89PNG\r\n\x1a\n') and len(raw)<len(data):
            return raw
    return None


def build(db):
    tool = thumbnailer()
    if tool is None:
        return
    # Generate derivatives after committing the library. A crash never hides the catalog.
    keys = db.execute("""SELECT a.hash FROM art a LEFT JOIN previews p ON p.hash=a.hash
                         WHERE p.hash IS NULL AND length(a.data)>65536""")
    for key, in keys:
        data,mime = db.execute('SELECT data,mime FROM art WHERE hash=?',(key,)).fetchone()
        try:
            raw = render(tool,data,mime)
        except (OSError,subprocess.SubprocessError):
            continue
        with db:
            db.execute('INSERT OR IGNORE INTO previews VALUES(?,?)',(key,raw))
