"""Open one local music folder in MPX. No network service or remote command."""
import argparse
from contextlib import closing, contextmanager, ExitStack
import hashlib
import json
import os
from pathlib import Path
import secrets
import select
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile

APP = Path(__file__).resolve().parents[1]
RUNTIME = APP / 'runtime'
ENTRY_LIMIT = 50_000
TITLE = 'Choose a dedicated music folder for MPX'


class Problem(Exception):
    """A path-free message suitable for display in the launcher."""


def choose_folder():
    if sys.platform == 'darwin':
        # AppKit works even with a Tk-free Python. No path is embedded in the script.
        script = """
ObjC.import('AppKit');
const app = $.NSApplication.sharedApplication;
app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
app.activateIgnoringOtherApps(true);
const panel = $.NSOpenPanel.openPanel;
panel.canChooseFiles = false;
panel.canChooseDirectories = true;
panel.canCreateDirectories = false;
panel.allowsMultipleSelection = false;
panel.message = "Choose a dedicated music folder for MPX";
panel.runModal === $.NSModalResponseOK ? ObjC.unwrap(panel.URL.path) : "";
"""
        reply = subprocess.run(['/usr/bin/osascript', '-l', 'JavaScript', '-e', script], capture_output=True)
        if reply.returncode:
            raise Problem('Cannot open the folder picker. Pass a folder path instead.')
        return reply.stdout.decode('utf-8').removesuffix('\n')
    try:
        import tkinter as tk
        from tkinter import filedialog
    except ImportError:
        raise Problem('The folder picker needs Python with Tk. Pass a folder path instead.') from None
    try:
        window = tk.Tk()
        try:
            window.withdraw()
            return filedialog.askdirectory(parent=window, title=TITLE, mustexist=True)
        finally:
            window.destroy()
    except tk.TclError:
        raise Problem('No graphical folder picker available. Pass a folder path instead.') from None


def redirected(info):
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, 'st_file_attributes', 0)
                                             & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def check_windows_path(path):
    # Check ancestors first, including junctions that is_symlink() misses.
    for part in (*reversed(path.parents), path):
        if redirected(part.lstat()):
            raise Problem('Choose a physical directory without links or reparse points.')


def music_root(value, *, serving=False):
    if not value.strip() or value in ('.', '..') or value.startswith(('//', '\\\\')):
        raise Problem('Select one dedicated local music folder.')
    path = Path(value).expanduser().absolute()
    if os.name == 'nt':
        import ctypes
        if (not path.drive or path.drive.startswith('\\')
                or ctypes.windll.kernel32.GetDriveTypeW(str(path.anchor)) not in (2, 3, 5, 6)):
            raise Problem('Choose a local drive, not a network share.')
        check_windows_path(path)
    if redirected(path.lstat()) or not path.is_dir():
        raise Problem('Select an existing physical music folder.')
    root = path.resolve(strict=True)
    if (root.is_mount() or APP.is_relative_to(root) or root.is_relative_to(APP / '.local')
            or (root.parent == Path(root.anchor) and os.name != 'nt')
            or (sys.platform == 'darwin' and root == Path('/private/tmp'))):
        raise Problem('Choose a dedicated music subfolder, outside application data and system roots.')
    # The bridge child may have no USERPROFILE on Windows. It only reopens a
    # pre-existing exact-root index and never chooses a folder or runs a scan.
    if not serving:
        home = Path.home().resolve()
        general = ('Desktop', 'Downloads', 'Documents', 'Library', 'AppData')
        if home.is_relative_to(root) or root in (home / name for name in general):
            raise Problem('Choose a dedicated music subfolder, outside your general home directories.')
    return root


def preflight(root, allow_large):
    """Reject excessively broad trees before indexing any tracks or creating state."""
    device = root.stat().st_dev
    pending = [root]
    count = 0
    while pending:
        directory = pending.pop()
        current = directory.lstat()
        if redirected(current) or current.st_dev != device:
            raise Problem('The folder changed. Choose a stable local music folder.')
        with os.scandir(directory) as entries:
            for entry in entries:
                count += 1
                if count > ENTRY_LIMIT and not allow_large:
                    raise Problem('Over 50,000 entries. Choose a narrower folder or use --allow-large with a path.')
                if entry.name.startswith('.'):
                    continue
                # Windows DirEntry.stat can report zero for the volume identity.
                info = os.lstat(entry.path)
                if redirected(info) or info.st_dev != device:
                    raise Problem('The music tree contains a link, reparse point or another volume.')
                if stat.S_ISDIR(info.st_mode):
                    pending.append(Path(entry.path))


def windows_source(root, rel):
    """Windows adapter for the catalog's POSIX descriptor-relative opener."""
    parts = rel.split('/')
    if any(p in ('', '.', '..') or '\\' in p or ':' in p for p in parts):
        raise OSError('invalid media path')
    path = Path(root).joinpath(*parts)
    check_windows_path(path)
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode):
        raise OSError('unexpected media type')
    stream = path.open('rb')
    try:
        check_windows_path(path)
        opened = os.fstat(stream.fileno())
        if not os.path.samestat(before, opened) or not os.path.samestat(opened, path.lstat()):
            raise OSError('media changed during open')
        return stream
    except BaseException:
        stream.close()
        raise


def profile_name(root):
    key = os.fsencode(os.path.normcase(str(root)))
    return 'portable-' + hashlib.sha256(key).hexdigest()[:24]


def database(profile):
    # The existing client stores its IndexedDB under .local/profiles/<profile>.
    local = APP / '.local'
    state = local / 'portable' / profile
    for folder in (local, state.parent, state, local / 'profiles', local / 'profiles' / profile):
        folder.mkdir(mode=0o700, exist_ok=True)
        if redirected(folder.lstat()) or not folder.is_dir():
            raise Problem('MPX state must use private local directories without links.')
    return state / 'catalog.sqlite'


@contextmanager
def opening(path):
    # Serialize admission, including first creation of both databases.
    # Never hold the directory lock while waiting on a playback request.
    with ExitStack() as stack:
        directory = None
        if sys.platform == 'darwin':
            import fcntl
            try:
                directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                stack.callback(os.close, directory)
                fcntl.flock(directory, fcntl.LOCK_EX)
            except OSError:
                directory = None
        for child in path.parent.iterdir():
            try:
                info = child.lstat()
            except FileNotFoundError:
                # A previous worker may close and remove its WAL at any time.
                if child.name.endswith(('-wal', '-shm', '-journal')):
                    continue
                raise
            if redirected(info) or not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise Problem('Unsafe file in the portable state directory.')
        yield directory


# A bounded, closed SQLite image can be read through the very descriptor
# whose identity we check. Other readers retain the normal playback path.
MAX_IMAGE = 32 * 1024 * 1024


def identity(info):
    return [info.st_dev, info.st_ino]


def binding(path, root):
    return [identity(p.lstat()) for p in (path.parent, path, root)]


def marker_for(path):
    return path.with_name('catalog.history-source')


def read_marker(stream):
    if os.fstat(stream.fileno()).st_size > 1024:
        raise ValueError('Oversized collection marker')
    value = json.loads(stream.read(1024))
    if (not isinstance(value, dict) or set(value) != {'mpx-source-v1', 'files', 'image'}
            or any(not isinstance(value[k], str) or len(value[k]) != 64
                   or any(c not in '0123456789abcdef' for c in value[k])
                   for k in ('mpx-source-v1', 'image'))):
        raise ValueError('Unknown collection marker')
    return value


def fingerprint(db):
    if db.execute('PRAGMA page_count').fetchone()[0] * db.execute('PRAGMA page_size').fetchone()[0] > MAX_IMAGE:
        return None
    return hashlib.sha256(db.serialize()).hexdigest()


def publish(path, opened, label, digest):
    marker = marker_for(path)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stage:
        try:
            # Never reassign the scanned bytes to a replacement that arrives
            # between the last validation and the atomic marker rename.
            files = [*opened, identity(os.fstat(stage.fileno()))]
            data = {'mpx-source-v1': label, 'files': files, 'image': digest}
            stage.write(json.dumps(data).encode())
            stage.flush()
            os.fsync(stage.fileno())
            os.replace(stage.name, marker)
        except BaseException:
            Path(stage.name).unlink(missing_ok=True)
            raise


def scan_index(catalog, path, root, directory):
    # Read SQLite's own view before and after the scan. Never bless a
    # restored generation based on paths, timestamps or track IDs.
    with closing(catalog.connect(path)) as db:
        if directory is None or not hasattr(db, 'serialize'):
            return catalog.scan(db, root)
        marker = marker_for(path)
        version = db.execute('PRAGMA data_version').fetchone()
        opened = binding(path, root)
        label = secrets.token_hex(32)
        try:
            if marker.exists():
                with marker.open('rb') as stream:
                    files = [*opened, identity(os.fstat(stream.fileno()))]
                    prior = read_marker(stream)
                if prior['files'] == files and prior['image'] == fingerprint(db):
                    label = prior['mpx-source-v1']
        except (OSError, ValueError, sqlite3.Error, RecursionError):
            # An unrecognised file isn't ours to replace.
            return catalog.scan(db, root)
        stats = catalog.scan(db, root)
        try:
            digest = fingerprint(db)
            if (digest and db.execute('PRAGMA data_version').fetchone() == version
                    and opened == binding(path, root) and opened[0] == identity(os.fstat(directory))):
                publish(path, opened, label, digest)
        except (OSError, sqlite3.Error):
            pass  # Without a matching committed image, playback alone remains available.
        return stats


def snapshot(stack, path, root):
    queue = stack.enter_context(closing(select.kqueue()))
    marker = marker_for(path)
    files = []
    for p in (path.parent, path, root, marker):
        fd = os.open(p, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        stack.callback(os.close, fd)
        info = os.fstat(fd)
        events = select.KQ_NOTE_DELETE | select.KQ_NOTE_RENAME | select.KQ_NOTE_REVOKE
        if p in (path, marker):
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                return
            events |= select.KQ_NOTE_WRITE | select.KQ_NOTE_EXTEND | select.KQ_NOTE_LINK | select.KQ_NOTE_ATTRIB
        queue.control([select.kevent(fd, filter=select.KQ_FILTER_VNODE,
                                    flags=select.KQ_EV_ADD, fflags=events)], 0)
        files.append((fd, identity(info)))
    opened = [key for _, key in files]
    with os.fdopen(files[3][0], 'rb', closefd=False) as stream:
        record = read_marker(stream)

    invalid = False

    def current():
        nonlocal invalid
        if invalid:
            return
        try:
            if (opened == [*binding(path, root), identity(marker.lstat())]
                    and all(not Path(str(path) + ext).exists() for ext in ('-wal', '-journal'))
                    and not queue.control(None, 1, 0)):
                return record['mpx-source-v1']
        except OSError:
            pass
        invalid = True

    if opened != record['files'] or not current():
        return
    with os.fdopen(files[1][0], 'rb', closefd=False) as stream:
        data = stream.read(MAX_IMAGE + 1)
    if len(data) > MAX_IMAGE or hashlib.sha256(data).hexdigest() != record['image']:
        return
    # The verified image is fully checkpointed. SQLite cannot open a WAL
    # from memory. Select rollback journal format only in this private copy.
    if data[18:20] != b'\x02\x02':
        return
    db = stack.enter_context(closing(sqlite3.connect(':memory:')))
    db.deserialize(data[:18] + b'\x01\x01' + data[20:])
    db.row_factory = sqlite3.Row
    db.execute('PRAGMA query_only=ON')
    source = db.execute("SELECT value FROM settings WHERE key='source_identity'").fetchone()
    if source and json.loads(source[0]) == opened[2] and current():
        return db, current


@contextmanager
def reader(catalog, path, root, *, locked):
    if locked and sys.platform == 'darwin' and hasattr(sqlite3.Connection, 'deserialize'):
        with ExitStack() as stack:
            try:
                verified = snapshot(stack, path, root)
            except (OSError, ValueError, sqlite3.Error, RecursionError):
                verified = None
            if verified:
                yield verified
                return
    with closing(catalog.connect(path)) as db:
        yield db, None


def launch(root, profile):
    node_name = 'node.exe' if os.name == 'nt' else 'node'
    bundled = RUNTIME / 'bin' / node_name
    node = str(bundled) if bundled.is_file() else shutil.which(node_name)
    if not node or not (APP / 'tools' / 'client.cjs').is_file():
        raise Problem('The legacy player needs Node and tools/client.cjs. Use --index-only for scanning. '
                      'For a separate session, open the MPX Portable HTML file in a browser.')
    keys = ('PATH', 'HOME', 'TMPDIR', 'LANG', 'LC_ALL', 'TZ', 'DISPLAY', 'XDG_RUNTIME_DIR',
            'WAYLAND_DISPLAY', 'SYSTEMROOT', 'WINDIR', 'USERPROFILE', 'LOCALAPPDATA',
            'APPDATA', 'TEMP', 'TMP', 'NODE_PATH', 'PLAYWRIGHT_BROWSERS_PATH')
    env = {k: os.environ[k] for k in keys if k in os.environ}
    env.update(MPX_PROFILE=profile, PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD='1')
    for key, directory in [('NODE_PATH', 'node_modules'), ('PLAYWRIGHT_BROWSERS_PATH', 'browsers')]:
        if (RUNTIME / directory).is_dir():
            env[key] = str(RUNTIME / directory)
    # The bridge spawns exactly this interpreter and this script, over stdio.
    command = [node, str(APP / 'tools' / 'client.cjs'), sys.executable, '-I', '-B',
               str(APP / 'tools' / 'portable.py'), '--serve', '--', str(root)]
    return subprocess.run(command, cwd=APP, env=env, shell=False).returncode


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument('folder', nargs='?', help='dedicated local folder (default: open a picker)')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--index-only', action='store_true', help='rescan without starting the player')
    mode.add_argument('--serve', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--allow-large', action='store_true', help='allow over 50,000 entries with an explicit path')
    args = parser.parse_args(argv)
    if args.folder is None and (args.index_only or args.allow_large or args.serve):
        parser.error('provide a music folder path')
    try:
        if sys.version_info < (3, 12):
            raise Problem('MPX needs Python 3.12 or newer with SQLite FTS5.')
        if args.folder is None:
            args.folder = choose_folder()
            if not args.folder:
                return 0
        root = music_root(args.folder, serving=args.serve)
        # Resolve relative input first. Never search the selected folder for tools.
        os.chdir(APP)
        if not args.serve:
            if not args.index_only:
                print('MPX is checking your music folder...', flush=True)
            preflight(root, args.allow_large)
        if not (APP / 'mpx' / 'catalog.py').is_file():
            raise Problem('Keep the launcher together with the MPX application files.')
        sys.path.insert(0, str(APP))
        from mpx import catalog, service
        if os.name == 'nt':
            # Both the scan and the bridge run in their own launcher process.
            catalog.open_source = windows_source
            os.environ['PATHEXT'] = '.EXE'
        profile = profile_name(root)
        db_path = database(profile)
        with ExitStack() as stack:
            with opening(db_path) as directory:
                if args.serve:
                    if not db_path.is_file():
                        raise Problem('Scan this folder before starting the player.')
                    db, collection = stack.enter_context(reader(catalog, db_path, root, locked=directory is not None))
                    row = db.execute("SELECT value FROM settings WHERE key='root'").fetchone()
                    if not row or row[0] != str(root):
                        raise Problem('The selected folder does not match this index.')
                    channel = stack.enter_context(closing(service.room(str(db_path) + '.room.sqlite')))
                else:
                    stats = scan_index(catalog, db_path, root, directory)
            if args.serve:
                service.serve(db, channel, collection=collection)
                return 0
        print(json.dumps(stats, sort_keys=True), flush=True)
        return 0 if args.index_only else launch(root, profile)
    except Problem as exc:
        print(f'MPX: {exc}', file=sys.stderr)
    except (FileNotFoundError, NotADirectoryError):
        print('MPX: Folder or runtime missing. Reconnect the drive or choose another folder.', file=sys.stderr)
    except (OSError, ValueError, RuntimeError, sqlite3.Error, ImportError):
        print('MPX: Check the media folder, writable app directory and SQLite FTS5 support.', file=sys.stderr)
    return 1


if __name__ == '__main__':
    os.umask(0o077)
    sys.exit(main())
