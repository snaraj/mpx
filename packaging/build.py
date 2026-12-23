"""Build a local-only OCI archive offline from distro Python and a reviewed app tree.

Only Debian-family Python 3.12 hosts are supported. Run as a non-root builder.
No image download, daemon, host configuration, media or developer environment.
"""
import argparse
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
CODE = ('__init__', '__main__', 'catalog', 'probe', 'runtime', 'service', 'sleeves')
EXTENSIONS = set("""_bisect _blake2 _bz2 _csv _datetime _decimal _hashlib _heapq _json
_lzma _md5 _multibytecodec _opcode _pickle _posixsubprocess _random _sha1 _sha2
_sha3 _socket _sqlite3 _ssl _statistics _struct _typing array binascii fcntl
grp math mmap select unicodedata zlib""".split())
TYPES = 'application/vnd.oci.image.'


def digest(data):
    return 'sha256:'+hashlib.sha256(data).hexdigest()


def encoded(value):
    return json.dumps(value,sort_keys=True,separators=(',',':')).encode()


def insert(archive, name, data, mode=0o444):
    item = tarfile.TarInfo(name.lstrip('/'))
    item.mode = mode
    item.size = len(data)
    archive.addfile(item,BytesIO(data))


def components():
    packages = ['libpython3.12-minimal','libpython3.12-stdlib','python3.12-minimal']
    entries = subprocess.check_output(['/usr/bin/dpkg-query','-L',*packages],text=True)
    binary = Path('/usr/bin/python3.12')
    files = {'usr/bin/python3':binary}
    executables = [binary]
    for line in entries.splitlines():
        src = Path(line)
        if not src.is_relative_to('/usr/lib/python3.12') or src.is_symlink() or not src.is_file():
            continue
        if src.suffix == '.so' and src.name.split('.')[0] in EXTENSIONS:
            executables.append(src)
        elif src.suffix != '.py' or src.name in ('sitecustomize.py','usercustomize.py'):
            continue
        files[line.lstrip('/')] = src
    for exe in executables:
        output = subprocess.check_output(['/usr/bin/ldd',exe],text=True,env={'PATH':'/usr/bin:/bin','LC_ALL':'C'})
        if 'not found' in output:
            raise ValueError('Missing runtime library')
        for match in re.finditer(r'(?:=>\s+|^\s*)(/[^\s]+)\s+\(',output,re.M):
            path = Path(match[1])
            if not path.resolve(strict=True).is_relative_to('/usr/lib'):
                raise ValueError('Unexpected dependency outside distribution libraries')
            files[str(path).lstrip('/')] = path.resolve()
    for package in packages:
        copyright_file = Path('/usr/share/doc')/package/'copyright'
        if copyright_file.is_file():
            files[str(copyright_file).lstrip('/')] = copyright_file.resolve()
    return files


def layer():
    output=BytesIO()
    with tarfile.open(fileobj=output,mode='w',format=tarfile.GNU_FORMAT) as tar:
        for folder in ('tmp','var/lib/mpx','app','etc'):
            d=tarfile.TarInfo(folder)
            d.type=tarfile.DIRTYPE
            d.mode=0o755
            tar.addfile(d)
        for name, path in sorted(components().items()):
            insert(tar,name,path.read_bytes(),0o555 if os.access(path,os.X_OK) else 0o444)
        for name in [*(f'mpx/{module}.py' for module in CODE),'tools/transfer.py']:
            path=ROOT/name
            if path.resolve(strict=True)!=path or path.stat().st_nlink!=1:
                raise ValueError('Source link refused')
            insert(tar,'app/'+name,path.read_bytes())
        insert(tar,'etc/passwd',b'mpx:x:65532:65532:MPX:/tmp:/sbin/nologin\n')
        insert(tar,'etc/group',b'mpx:x:65532:\n')
    return output.getvalue()


def descriptor(media,data):
    return dict(mediaType=TYPES+media,digest=digest(data),size=len(data))


def build(out,revision):
    if sys.version_info[:2] != (3,12) or os.getuid()==0 or platform.system()!='Linux':
        raise SystemExit('Use a non-root Python 3.12 Linux builder')
    if not re.fullmatch('[0-9a-f]{40}',revision):
        raise SystemExit('A full source commit is required')
    arch={'x86_64':'amd64','aarch64':'arm64'}[platform.machine()]
    data=layer()
    settings=dict(User='65532:65532',WorkingDir='/app',
                  Env=['PATH=/usr/bin','HOME=/tmp','PYTHONDONTWRITEBYTECODE=1','PYTHONUNBUFFERED=1'],
                  Entrypoint=['/usr/bin/python3','-m','mpx.runtime'],
                  Labels={'org.opencontainers.image.revision':revision})
    config=encoded(dict(architecture=arch,os='linux',config=settings,rootfs=dict(type='layers',diff_ids=[digest(data)])))
    manifest=encoded(dict(schemaVersion=2,mediaType=TYPES+'manifest.v1+json',
                          config=descriptor('config.v1+json',config),layers=[descriptor('layer.v1.tar',data)]))
    item=descriptor('manifest.v1+json',manifest)
    item['platform']=dict(architecture=arch,os='linux')
    item['annotations']={'org.opencontainers.image.ref.name':revision,
                         'io.containerd.image.name':'localhost/mpx:'+revision}
    with tarfile.open(out,mode='x',format=tarfile.GNU_FORMAT) as tar:
        insert(tar,'oci-layout',encoded({'imageLayoutVersion':'1.0.0'}))
        insert(tar,'index.json',encoded(dict(schemaVersion=2,manifests=[item])))
        for blob in [manifest,config,data]:
            insert(tar,'blobs/'+digest(blob).replace(':','/'),blob)
    print('localhost/mpx@'+digest(manifest))


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive',type=Path)
    parser.add_argument('revision')
    args=parser.parse_args()
    os.umask(0o077)
    build(args.archive,args.revision)
