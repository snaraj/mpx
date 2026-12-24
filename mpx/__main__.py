import argparse
import json
import os
from pathlib import Path
import sqlite3
from contextlib import closing
from .catalog import connect, scan
from .service import serve, room


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(prog='python3 -m mpx')
    parser.add_argument('--db',type=Path, default=Path('.local/library.sqlite'))
    actions = parser.add_subparsers(dest='command', required=True)
    scanner = actions.add_parser('scan',help='Index a dedicated media folder read-only')
    scanner.add_argument('folder')
    scanner.add_argument('--defer-hash', action='store_true',
                         help='Read metadata now and hash each recording before first playback')
    actions.add_parser('serve',help='Run the private server on stdin and stdout')
    actions.add_parser('summary',help='Report aggregate counts only')
    args = parser.parse_args()
    if args.command != 'scan' and not args.db.is_file():
        parser.error('Scan a media folder first.')
    if args.command == 'scan' and args.db.resolve().is_relative_to(Path(args.folder).resolve()):
        parser.error('Keep your private index outside the music folder.')
    args.db.parent.mkdir(parents=True,exist_ok=True)
    try:
        with closing(connect(args.db)) as db:
            if args.command == 'scan':
                print(json.dumps(scan(db,args.folder,defer_hash=args.defer_hash)))
            elif args.command == 'serve':
                with closing(room(str(args.db)+".room.sqlite")) as channel:
                    serve(db,channel)
            else:
                rows = db.execute('SELECT mime,count(*),sum(size) FROM copies WHERE present=1 GROUP BY mime')
                print(json.dumps({k:dict(count=n,bytes=size) for k,n,size in rows}))
    except (OSError,ValueError,sqlite3.Error) as error:
        parser.exit(1,f'Operation failed ({type(error).__name__}). Check media, index location and permissions.\n')


if __name__ == '__main__':
    main()
