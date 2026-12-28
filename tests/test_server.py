from contextlib import closing, contextmanager
import errno
import hashlib
import io
import json
import os
from pathlib import Path
import random
from tempfile import TemporaryDirectory
from unittest import TestCase, mock
import wave
from mpx import catalog, service


def write_wav(path, count=1000):
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path),'wb') as stream:
        stream.setparams((1,2,44100,0,'NONE','NONE'))
        stream.writeframes(b'\x01\x10'*count)


class ServerTests(TestCase):
    def setUp(self):
        tmp=TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root=Path(tmp.name)/'recordings'
        self.one=self.root/'A'/'Café Station.wav'
        self.two=self.root/'B'/self.one.name
        write_wav(self.one)
        write_wav(self.two)
        self.db=catalog.connect(Path(tmp.name)/'library.sqlite')
        self.addCleanup(self.db.close)
        self.channel=service.room(self.root.parent/'room.sqlite')
        self.addCleanup(self.channel.close)
        catalog.scan(self.db,self.root)
        self.a,self.b=catalog.lookup(self.db)['items']

    def test_independent_copies_releases_and_fts_pagination(self):
        self.assertEqual(self.a['sha256'], self.b['sha256'])
        for key in ('release','id'):
            self.assertNotEqual(self.a[key], self.b[key])
        first=catalog.lookup(self.db,'cafE sta',limit=1)
        second=catalog.lookup(self.db,'café',after=first['next'],limit=1)
        self.assertEqual(first['items']+second['items'],[self.a,self.b])
        self.assertIsNone(second['next'])
        self.assertEqual(catalog.lookup(self.db,'café',release=self.b['release'])['items'],[self.b])
        self.assertNotIn('path',catalog.detail(self.db,self.a['id']))

    def test_read_only_rescan(self):
        expected=self.one.read_bytes()
        before=self.one.stat().st_mtime_ns
        with mock.patch.object(catalog.metadata,'probe',side_effect=AssertionError):
            stats=catalog.scan(self.db,self.root)
        self.assertEqual(stats['unchanged'],2)
        self.assertEqual(self.one.read_bytes(),expected)
        self.assertEqual(self.one.stat().st_mtime_ns,before)
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])

    def test_changed_file_pinned_and_missing_copy(self):
        write_wav(self.one,250)
        with self.assertRaises(RuntimeError):
            catalog.chunk(self.db,self.a['id'],0,1)
        self.two.unlink()
        stats=catalog.scan(self.db,self.root)
        self.assertEqual(stats['unavailable'],1)
        self.assertEqual(len(catalog.lookup(self.db)['items']),1)
        with self.assertRaises(LookupError):
            catalog.chunk(self.db,self.b['id'],0,1)
        with self.assertRaises(RuntimeError):
            catalog.chunk(self.db,self.a['id'],0,1,self.a['sha256'])
        self.assertEqual(catalog.detail(self.db,self.a['id'])['size'],self.one.stat().st_size)

    def test_symlink_directory_substitution(self):
        self.one.parent.rename(self.root/'backup')
        self.one.parent.symlink_to(self.root/'backup',target_is_directory=True)
        with self.assertRaises(OSError):
            catalog.chunk(self.db,self.a['id'],0,1)
        (self.root/'hidden.wav').symlink_to(self.two)
        catalog.scan(self.db,self.root)
        self.assertEqual(len(catalog.lookup(self.db)['items']),2)

    def test_disconnected_or_interrupted_scan_rolls_back(self):
        def snapshot():
            return self.db.execute('SELECT * FROM copies ORDER BY seq').fetchall()

        before = snapshot()
        write_wav(self.one, 3300)
        write_wav(self.two, 3200)
        original = catalog.open_source
        failure = OSError(errno.EIO, 'interrupted WAV header read')

        @contextmanager
        def fail_second(root, rel):
            with original(root, rel) as stream:
                if rel != self.two.relative_to(self.root).as_posix():
                    yield stream
                    return
                read = stream.read

                def interrupted_read(size):
                    if stream.tell() == 12:  # Inside the WAV parser, after RIFF/size/WAVE.
                        first = catalog.detail(self.db, self.a['id'])
                        self.assertEqual(first['size'], self.one.stat().st_size)
                        raise failure
                    return read(size)

                with mock.patch.object(stream, 'read', side_effect=interrupted_read):
                    yield stream

        with mock.patch.object(catalog, 'open_source', fail_second):
            with self.assertRaises(OSError) as raised:
                catalog.scan(self.db, self.root)
        self.assertIs(raised.exception, failure)
        self.assertFalse(self.db.in_transaction)
        self.assertEqual(snapshot(), before)
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])
        with self.assertRaises(OSError):
            catalog.scan(self.db,self.root/'unmounted')
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])
        self.assertEqual(catalog.scan(self.db, self.root)['indexed'], 2)

    def test_unstable_or_unreadable_second_copy_rolls_back_index_and_search(self):
        def rows():
            return self.db.execute('SELECT * FROM copies ORDER BY seq').fetchall()

        before = rows()
        write_wav(self.one, 3200)
        probe = catalog.metadata.probe
        for fault in ('rewrite', 'replace', 'unsupported'):
            with self.subTest(fault=fault):
                write_wav(self.two, 3300)

                def inspect(stream, suffix):
                    info = probe(stream, suffix)
                    if os.path.samestat(os.fstat(stream.fileno()), self.one.stat()):
                        info['tags']['title'] = ['Transient']
                        return info
                    self.assertEqual(len(catalog.lookup(self.db, 'transient')['items']), 1)
                    if fault == 'unsupported':
                        raise catalog.metadata.UnsupportedAudio('cannot inspect')
                    if fault == 'replace':
                        replacement = self.root / 'replacement'
                        write_wav(replacement, 4000)
                        replacement.replace(self.two)
                    else:
                        write_wav(self.two, 4000)
                    return info

                with mock.patch.object(catalog.metadata, 'probe', inspect):
                    with self.assertRaises(OSError):
                        catalog.scan(self.db, self.root)
                self.assertFalse(self.db.in_transaction)
                self.assertEqual(rows(), before)
                self.assertEqual(catalog.lookup(self.db, 'café')['items'], [self.a, self.b])
                self.assertEqual(catalog.lookup(self.db, 'transient')['items'], [])
        self.assertEqual(catalog.scan(self.db, self.root)['indexed'], 2)

    def test_disconnected_mount_or_empty_scan_preserves_catalog(self):
        moved = self.root.with_name('original-root')
        self.root.rename(moved)
        self.root.mkdir()
        write_wav(self.root/'other.wav')
        with self.assertRaisesRegex(ValueError, 'volume'):
            catalog.scan(self.db,self.root)
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])
        self.root.rename(self.root.with_name('replacement'))
        moved.rename(self.root)
        self.one.unlink()
        self.two.unlink()
        with self.assertRaisesRegex(ValueError, 'empty scan'):
            catalog.scan(self.db,self.root)
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])

    def test_random_ranges_and_eof(self):
        rnd=random.Random(719)
        data=self.one.read_bytes()
        for _ in range(150):
            start=rnd.randrange(len(data))
            count=rnd.randint(1,len(data)*2)
            block,size,mime,digest=catalog.chunk(self.db,self.a['id'],start,count,self.a['sha256'])
            self.assertEqual(block,data[start:start+count])
            self.assertEqual(size,len(data))
            self.assertEqual(mime,'audio/wav')
            self.assertEqual(digest,hashlib.sha256(data).hexdigest())
        with self.assertRaises(IndexError):
            catalog.chunk(self.db,self.a['id'],len(data),1)
        for offset,count in ((-1,8),(True,8),(1,0),(2,1024**2+1)):
            with self.assertRaises(ValueError):
                catalog.chunk(self.db,self.a['id'],offset,count)

    def command(self, action, client='speaker', **kwargs):
        rev = service.state(self.channel)['rev']
        return service.handle(self.db, self.channel,
                              dict(op='control', action=action, client=client, rev=rev, **kwargs))

    def call(self, op, **params):
        return service.handle(self.db, self.channel, dict(op=op, **params))

    def test_transport_cannot_supply_a_collection_label(self):
        with self.channel:
            self.channel.execute("UPDATE transport SET state=json_set(state,'$.collection',?)", ('a'*64,))
        self.assertNotIn('collection', self.call('state', collection=True))

    def test_legacy_restore_never_attaches_consent_to_rows(self):
        self.assertNotIn('collection', self.call('search', collection=True))
        incoming = catalog.connect(self.root.parent/'replacement.sqlite')
        target = catalog.connect(self.root.parent/'library.sqlite')
        self.addCleanup(incoming.close)
        self.addCleanup(target.close)
        replacement = self.root.parent/'replacement'
        write_wav(replacement/'other.wav')
        catalog.scan(incoming, replacement)
        lookup = catalog.lookup

        def restore_after_page(*args):
            page = lookup(*args)
            incoming.backup(target)
            return page

        with mock.patch.object(catalog, 'lookup', restore_after_page):
            page = self.call('search', collection=True)
        self.assertEqual(page['items'], [self.a, self.b])
        self.assertNotIn('collection', page)
        fresh = self.call('search', collection=True)
        self.assertEqual(len(fresh['items']), 1)
        self.assertNotIn('collection', fresh)
        self.assertFalse(self.db.in_transaction)

    def test_legacy_prepared_detail_preserves_caller_transaction(self):
        track = self.a['id']
        with self.db:
            self.db.execute("UPDATE copies SET sha256='' WHERE id=?", (track,))
        self.db.execute('BEGIN')
        self.db.execute("INSERT INTO settings VALUES ('uncommitted', 'pending')")
        result = self.call('detail', track=track, prepare=True, collection=True)
        self.assertNotIn('collection', result)
        self.assertEqual(result['sha256'], self.a['sha256'])
        self.assertTrue(self.db.in_transaction)
        self.db.rollback()
        self.assertFalse(self.db.execute("SELECT 1 FROM settings WHERE key='uncommitted'").fetchone())
        self.assertFalse(self.call('detail', track=track)['sha256'])
        self.call('detail', track=track, prepare=True, collection=True)
        self.assertFalse(self.db.in_transaction)
        self.assertEqual(self.call('detail', track=track)['sha256'], self.a['sha256'])

    def test_legacy_backup_cannot_establish_collection_identity(self):
        # Even an apparently usable nonce can belong to several different
        # indices after a backup. The reference service cannot attest them.
        self.assertIsNone(self.db.execute("SELECT 1 FROM settings WHERE key='collection'").fetchone())
        with self.db:
            self.db.execute("INSERT INTO settings VALUES ('collection', ?)", ('a'*32,))
        with closing(catalog.connect(self.root.parent/'older.sqlite')) as older:
            self.db.backup(older)
            write_wav(self.root/'another.wav')
            catalog.scan(self.db, self.root)
            for db, count in ((self.db, 3), (older, 2)):
                page = service.handle(db, self.channel, dict(op='search', collection=True))
                self.assertEqual(len(page['items']), count)
                self.assertNotIn('collection', page)
                for request in (dict(op='state'), dict(op='detail', track=self.a['id'])):
                    reply = service.handle(db, self.channel, dict(request, collection=True))
                    self.assertNotIn('collection', reply)
                    self.assertEqual(reply, service.handle(db, self.channel, request))

    def test_legacy_open_during_restore_returns_no_collection(self):
        dbdir = self.root.parent
        name, replacement = dbdir / 'current.sqlite', dbdir / 'restored.sqlite'
        for path in (name, replacement):
            with closing(catalog.connect(path)) as db:
                self.db.backup(db)
                with db:
                    db.execute("INSERT OR REPLACE INTO settings VALUES ('collection', ?)", ('a'*32,))
                    if path == replacement:
                        db.execute('UPDATE copies SET present=0 WHERE id=?', (self.b['id'],))
        connect = catalog.sqlite3.connect

        def restore(*args, **kwargs):
            db = connect(*args, **kwargs)
            name.rename(dbdir / 'prior.sqlite')
            replacement.rename(name)
            return db

        with mock.patch.object(catalog.sqlite3, 'connect', restore):
            with closing(catalog.connect(name)) as original:
                prior = service.handle(original, self.channel, dict(op='search', collection=True))
        with closing(catalog.connect(name)) as current:
            fresh = service.handle(current, self.channel, dict(op='search', collection=True))
        self.assertEqual((len(prior['items']), len(fresh['items'])), (2, 1))
        self.assertNotIn('collection', prior)
        self.assertNotIn('collection', fresh)

    def test_search_cursor_and_explicit_detail_preparation(self):
        track = self.a['id']
        with self.db:
            self.db.execute("UPDATE copies SET sha256='' WHERE id=?", (track,))
        first = self.call('search', query='café', limit=1)
        second = self.call('search', query='café', after=first['next'], limit=200)
        self.assertEqual([row['id'] for row in first['items'] + second['items']],
                         [track, self.b['id']])
        self.assertIsNone(second['next'])
        for limit in (201, True, 0):
            with self.assertRaises(ValueError):
                self.call('search', limit=limit)
        for params in ({}, {'prepare': False}, {'prepare': 1}, {'prepare': 'true'}):
            self.assertEqual(self.call('detail', track=track, **params)['sha256'], '')
        self.assertEqual(self.call('detail', track=track, prepare=True)['sha256'], self.a['sha256'])

    def test_lyrics_preserve_timing_and_prefer_embedded_text(self):
        track = self.a['id']
        self.assertEqual(self.call('lyrics', track=track), dict(source='none', text=''))
        with self.db:
            self.db.execute('UPDATE copies SET tags=? WHERE id=?',
                            (json.dumps({'lyrics_url': ['https://example.invalid/']}), track))
        self.assertEqual(self.call('lyrics', track=track), dict(source='none', text=''))
        timed = '[00:01.25]Fixture\r\n[00:02.00]β\r\n'
        for encoding in ('utf-8-sig', 'utf-16'):
            self.one.with_suffix('.LRC').write_bytes(timed.encode(encoding))
            self.assertEqual(self.call('lyrics', track=track), dict(source='sidecar', text=timed))
        for key in ('LYRICS', 'UNSYNCED LYRICS', 'lyrics-eng', 'USLT'):
            embedded = '  [00:10]Embedded\n'
            with self.db:
                self.db.execute('UPDATE copies SET tags=? WHERE id=?',
                                (json.dumps({key: ['', embedded]}), track))
            self.assertEqual(self.call('lyrics', track=track), dict(source='embedded', text=embedded))
        with self.assertRaises(LookupError):
            self.call('lyrics', track='absent')
        for bad in ('../path', '', True, [], 'x' * 65):
            with self.assertRaises(ValueError):
                self.call('lyrics', track=bad)

    def test_lyrics_sidecars_are_bounded_and_never_follow_links(self):
        track = self.a['id']
        side = self.one.with_suffix('.lrc')
        absent = dict(text='', source='none')
        with mock.patch.object(service, 'MAX_LYRICS', 8):
            for data in (b'X' * 9, b'\xff', b'a\0b', b'  '):
                side.write_bytes(data)
                self.assertEqual(self.call('lyrics', track=track), absent)
            side.write_bytes(b'X' * 8)
            self.assertEqual(self.call('lyrics', track=track)['text'], 'X' * 8)
            with self.db:
                self.db.execute('UPDATE copies SET tags=? WHERE id=?',
                                (json.dumps({'lyrics': ['é' * 5]}), track))
            self.assertEqual(self.call('lyrics', track=track)['source'], 'sidecar')
        with self.db:
            self.db.execute("UPDATE copies SET tags='{}' WHERE id=?", (track,))
        side.unlink()
        outside = self.root.parent / 'unrelated'
        outside.write_bytes(b'unrelated')
        side.symlink_to(outside)
        self.assertEqual(self.call('lyrics', track=track), absent)
        side.unlink()
        side.hardlink_to(outside)
        self.assertEqual(self.call('lyrics', track=track), absent)
        side.unlink()
        side.write_bytes(b'changed')
        self.one.parent.rename(self.root / 'moved')
        self.one.parent.symlink_to(self.root / 'moved', target_is_directory=True)
        with self.assertRaises(OSError):
            self.call('lyrics', track=track)

    def test_sidecar_read_rechecks_both_snapshots(self):
        side = self.one.with_suffix('.lrc')
        snapshot = catalog.snapshot
        for changed in (side, self.one):
            side.write_bytes(b'fixture')

            @contextmanager
            def replace(root, path, expected):
                with snapshot(root, path, expected) as stream:
                    yield stream
                    if path.samefile(side):
                        changed.write_bytes(b'replaced')

            with mock.patch.object(catalog, 'snapshot', replace), self.assertRaises(OSError):
                self.call('lyrics', track=self.a['id'])
        with self.assertRaises(OSError):
            self.call('lyrics', track=self.a['id'])

    def test_artist_aggregates_present_copies_and_only_explicit_metadata(self):
        tags = dict(genre=['Rock', 'Ambient'], publisher=['Example'], composer=['One'],
                    songwriter=['One', 'Two'], song_writers=[' Two '], producers=['Two'],
                    vocals=['Voice'], writer=['Other'], lyricist=['Words'],
                    artist_bio=['  Fixture biography  '], comment=['Unrelated comment'],
                    artist_url=['https://example.invalid/group', 'file:///private', 'javascript:bad',
                                'https://user:pass@example.invalid', 'https://[', 'https://bad host/'])
        with self.db:
            self.db.execute("UPDATE copies SET artist='Band',album_artist='Band',year='2003',tags=? WHERE id=?",
                            (json.dumps(tags), self.a['id']))
            self.db.execute("UPDATE copies SET artist='Guest',album_artist='Band',year='1999',tags=? WHERE id=?",
                            (json.dumps(dict(genre=['Rock'], label=['Example'], producer=['Two'])), self.b['id']))
        self.assertEqual(self.call('artist', name='Band'), dict(
            name='Band', tracks=2, releases=2, years=['1999', '2003'], genres=['Ambient', 'Rock'],
            labels=['Example'], credits=['Composer — One', 'Lyricist — Words', 'Producer — Two',
                                        'Songwriter — One', 'Songwriter — Two', 'Vocalist — Voice',
                                        'Writer — Other'], bio='Fixture biography',
            links=['https://example.invalid/group']))
        self.assertEqual(self.call('artist', name='Guest')['bio'], '')
        with self.db:
            self.db.execute('UPDATE copies SET release=?', (self.a['release'],))
        self.assertEqual(self.call('artist', name='Band')['releases'], 1)
        with self.db:
            self.db.execute('UPDATE copies SET present=0 WHERE id=?', (self.a['id'],))
        result = self.call('artist', name='Band')
        self.assertEqual((result['tracks'], result['years'], result['links']), (1, ['1999'], []))
        self.assertEqual(result['credits'], ['Producer — Two'])
        self.assertEqual(self.call('artist', name="Band' OR 1=1 --")['tracks'], 0)
        for name in ([], True, None, ' ', 'A\0B', 'x' * 1025):
            with self.assertRaises(ValueError):
                self.call('artist', name=name)

    def test_sequence_and_zero_based_edits_preserve_repeats_and_ownership(self):
        a, b = self.a['id'], self.b['id']
        self.command('select', track=b)
        self.command('enqueue', track=b)
        started = self.command('sequence', 'phone', tracks=[a, b, a, a], here=False)
        self.assertEqual((started['track'], started['queue'], started['owner']), (a, [b, a, a], 'speaker'))
        self.assertTrue(started['playing'])
        steps = [
            ('prepend', dict(track=a), [a, b, a, a]),
            ('move', dict(index=1, to=3), [a, a, a, b]),
            ('move', dict(index=3, to=0), [b, a, a, a]),
            ('remove', dict(index=1), [b, a, a]),
        ]
        for offset, (action, params, expected) in enumerate(steps, 1):
            state = self.command(action, 'phone', **params)
            self.assertEqual(state, dict(started, queue=expected, rev=started['rev'] + offset))
        repeated = self.command('sequence', 'phone', tracks=[a], here=True)
        self.assertEqual(repeated['owner'], 'phone')
        self.assertEqual(repeated['occurrence'], started['occurrence'] + 1)
        self.assertEqual(repeated['queue'], [])
        self.assertTrue(repeated['playlist'])
        self.assertFalse(self.command('next', 'phone')['playing'])
        self.assertFalse(self.command('select', 'phone', track=b).get('playlist'))

    def test_queue_validation_and_stale_revisions_are_atomic(self):
        a, b = self.a['id'], self.b['id']
        before = self.command('sequence', tracks=[a, a, a], here=True)
        with self.db:
            self.db.execute('UPDATE copies SET present=0 WHERE id=?', (b,))
        for action, params in [('sequence', dict(tracks=[a])), ('prepend', dict(track=a)),
                               ('move', dict(index=0, to=1)), ('remove', dict(index=1))]:
            with self.assertRaises(RuntimeError):
                self.call('control', client='other', rev=0, action=action, **params)
        for tracks in ([], 'abc', [a, False], [None], [[]], [a] * 501, ['x' * 65]):
            with self.assertRaises(ValueError):
                self.command('sequence', tracks=tracks)
        with self.assertRaises(ValueError):
            self.command('sequence', tracks=[a], here=1)
        for bad in (-1, 2, 0.0, False, None, '1'):
            with self.assertRaises(ValueError):
                self.command('remove', index=bad)
            with self.assertRaises(ValueError):
                self.command('move', index=0, to=bad)
        with self.assertRaises(LookupError):
            self.command('sequence', tracks=[a, b], here=True)
        with self.assertRaises(LookupError):
            self.command('prepend', track=b)
        self.assertEqual(self.call('state'), before)

    def test_wire_accepts_full_sequence_and_observes_new_labels(self):
        a = self.a['id']
        commands = [('sequence', dict(tracks=[a] * 500, here=True)), ('prepend', dict(track=a)),
                    ('move', dict(index=499, to=0)), ('remove', dict(index=499))]
        requests = [dict(op='control', action=action, client='speaker', rev=i, **params)
                    for i, (action, params) in enumerate(commands)]
        requests.extend([dict(op='lyrics', track=a), dict(op='artist', name=self.a['artist'])])
        source = io.BytesIO(b''.join(json.dumps(req).encode() + b'\n' for req in requests))
        output, labels = io.StringIO(), []
        service.serve(self.db, self.channel, source, output, observer=lambda *args: labels.append(args[:2]))
        results = [json.loads(line)['result'] for line in output.getvalue().splitlines()]
        self.assertEqual([len(result['queue']) for result in results[:4]], [499, 500, 500, 499])
        self.assertEqual(labels, [('control', action) for action, _ in commands]
                         + [('lyrics', 'unknown'), ('artist', 'unknown')])
        self.command('prepend', track=a)
        with self.assertRaises(ValueError):
            self.command('prepend', track=a)

    def test_next_skips_missing_entries_in_order_and_keeps_tail(self):
        write_wav(self.root / 'C' / 'Another.wav')
        catalog.scan(self.db, self.root)
        a, b = self.a['id'], self.b['id']
        c = catalog.lookup(self.db, 'Another')['items'][0]['id']
        self.command('select', track=a)
        for item in (b, b, c, b, a):
            self.command('enqueue', track=item)
        self.two.unlink()
        catalog.scan(self.db, self.root)

        advanced = self.command('next', client='phone')
        self.assertEqual(advanced['track'], c)
        self.assertEqual(advanced['queue'], [b, a])
        self.assertEqual(advanced['owner'], 'speaker')
        self.assertTrue(advanced['playing'])
        self.assertEqual(advanced['occurrence'], 2)
        following = self.command('next', client='phone')
        self.assertEqual(following['track'], a)
        self.assertEqual(following['queue'], [])
        self.assertEqual(following['occurrence'], 3)

    def test_next_exhausts_unavailable_queue_without_starting_an_occurrence(self):
        self.command('select', track=self.a['id'])
        for _ in range(2):
            self.command('enqueue', track=self.b['id'])
        self.two.unlink()
        catalog.scan(self.db, self.root)
        before = service.state(self.channel)
        with self.assertRaises(LookupError):
            self.command('select', track=self.b['id'])
        self.assertEqual(service.state(self.channel), before)
        stopped = self.command('next', client='phone')
        self.assertEqual(stopped['track'], self.a['id'])
        self.assertEqual(stopped['owner'], 'speaker')
        self.assertFalse(stopped['playing'])
        self.assertEqual(stopped['queue'], [])
        self.assertEqual(stopped['occurrence'], 1)
        self.assertEqual(self.call('state'), stopped)

    def test_local_seek_only_is_advertised_on_state_and_control_without_storage(self):
        initial = self.call('state')
        self.assertIs(initial['local_seek_only'], True)
        self.assertEqual(initial, dict(service.state(self.channel), local_seek_only=True))
        with mock.patch.object(service.time, 'time', return_value=10):
            started = self.command('select', track=self.a['id'])
        self.assertIs(started['local_seek_only'], True)
        with mock.patch.object(service.time, 'time', return_value=10 + service.HEARTBEAT_SECONDS):
            self.assertEqual(self.call('state', client='speaker'), started)
        stored, = self.channel.execute('SELECT state FROM transport WHERE slot=1').fetchone()
        self.assertNotIn('local_seek_only', json.loads(stored))

    def test_repeated_occurrences_are_independent_of_command_revisions(self):
        initial = service.handle(self.db, self.channel, dict(op='state'))
        self.assertIs(type(initial['occurrence']), int)
        self.assertEqual(initial['occurrence'], 0)
        a = self.a['id']
        self.assertEqual(self.command('select', track=a)['occurrence'], 1)
        self.assertEqual(self.command('select', track=a)['occurrence'], 2)
        for _ in range(2):
            self.assertEqual(self.command('enqueue', track=a)['occurrence'], 2)
        for action in ('pause', 'play', 'take'):
            self.assertEqual(self.command(action, client='phone')['occurrence'], 2)
        for occurrence in (3, 4):
            advanced = self.command('next')
            self.assertEqual(advanced['track'], a)
            self.assertEqual(advanced['occurrence'], occurrence)
        self.assertEqual(self.command('enqueue', track=a)['occurrence'], 4)
        self.assertEqual(self.command('clear')['occurrence'], 4)
        self.assertEqual(self.command('next')['occurrence'], 4)
        self.assertEqual(service.state(self.channel)['occurrence'], 4)

    def test_legacy_room_defaults_occurrence_without_losing_state(self):
        legacy = dict(owner=None, playing=False, track=self.a['id'], queue=[self.a['id']])
        with self.channel:
            self.channel.execute('UPDATE transport SET rev=9, state=?', (json.dumps(legacy),))
        self.assertEqual(service.state(self.channel), dict(legacy, rev=9, occurrence=0))
        self.assertEqual(self.command('play')['occurrence'], 0)
        self.assertEqual(self.command('next')['occurrence'], 1)

    def test_remote_ordering_and_reconnect(self):
        def command(action,client,rev,**kwargs):
            return service.control(self.db,self.channel,dict(action=action,client=client,rev=rev,**kwargs))
        first=command('select','speaker',0,track=self.a['id'])
        self.assertTrue(first['playing'])
        queued=command('enqueue','phone',1,track=self.b['id'])
        with self.assertRaises(RuntimeError):
            command('pause','stale',1)
        self.assertEqual(service.state(self.channel),queued)
        self.assertEqual(queued['owner'],'speaker')
        self.assertFalse(command('pause','phone',2)['playing'])
        self.assertEqual(command('next','phone',3)['track'],self.b['id'])
        moved=command('take','phone',4)
        self.assertEqual(moved['owner'],'phone')
        second=service.room(self.root.parent/'room.sqlite')
        self.addCleanup(second.close)
        self.assertEqual(service.state(second),moved)
        self.assertFalse(command('next','phone',5)['playing'])

    def test_inactive_player_releases_ownership_without_dropping_queue(self):
        def send(rev,client,action,now,**kwargs):
            return service.control(self.db,self.channel,dict(rev=rev,client=client,action=action,**kwargs),now=now)
        send(0,'speaker','select',10,track=self.a['id'])
        send(1,'remote','enqueue',11,track=self.b['id'])
        service.state(self.channel,'speaker',now=19)
        self.assertTrue(service.state(self.channel,'remote',now=28)['playing'])
        expired=service.state(self.channel,'remote',now=35)
        self.assertIsNone(expired['owner'])
        self.assertFalse(expired['playing'])
        self.assertEqual(expired['queue'],[self.b['id']])
        self.assertEqual(expired['occurrence'], 1)
        with self.assertRaises(RuntimeError):
            send(2,'speaker','play',36)
        restored=send(3,'remote','play',36)
        self.assertTrue(restored['playing'])
        self.assertEqual(restored['owner'],'remote')

    def test_transport_during_scan(self):
        index=catalog.connect(self.root.parent/'library.sqlite')
        self.addCleanup(index.close)
        index.execute('BEGIN IMMEDIATE')
        started=service.control(self.db,self.channel,dict(client='speaker',rev=0,action='select',track=self.a['id']))
        self.assertTrue(started['playing'])
        index.rollback()

    def test_previews_are_separate_from_original_art(self):
        import base64
        original=b'\xff\xd8\xff'+b'x'*70000
        preview=b'\x89PNG\r\n\x1a\nsmall'
        (self.one.parent/'cover.jpg').write_bytes(original)
        with mock.patch.object(catalog.sleeves,'thumbnailer',return_value='test'), \
                mock.patch.object(catalog.sleeves,'render',return_value=preview) as render:
            catalog.scan(self.db,self.root)
            catalog.scan(self.db,self.root)
            render.assert_called_once()
        key=catalog.detail(self.db,self.a['id'])['cover']
        for small,expect in ((True,preview),(False,original)):
            result=service.handle(self.db,self.channel,dict(op='cover',hash=key,preview=small))
            self.assertEqual(base64.b64decode(result['data']),expect)
        self.assertEqual((self.one.parent/'cover.jpg').read_bytes(),original)

    def test_incomplete_media_does_not_leak_to_search(self):
        (self.root/'unplayable.flac').write_bytes(b'fLaC')
        report=catalog.scan(self.db,self.root)
        self.assertEqual(report['skipped'],1)
        self.assertEqual(len(catalog.lookup(self.db)['items']),2)

    def test_invalid_frames_and_read_path_injection(self):
        source=io.BytesIO(b'invalid\n{"op":"read","offset":-1}\n{"op":"detail","track":"../file"}\n{"op":"state"}\n')
        output=io.StringIO()
        service.serve(self.db,self.channel,source,output)
        replies=[json.loads(line) for line in output.getvalue().splitlines()]
        self.assertEqual([r['ok'] for r in replies],[False,False,False,True])
        self.assertNotIn(str(self.root),output.getvalue())

    def test_observer_gets_only_classified_activity_and_exact_byte_counts(self):
        requests = [
            service.HEALTH_REQUEST,
            dict(op='state', client='private-client'),
            dict(op='search', query='private-query'),
            dict(op='read', track=self.a['id'], sha256=self.a['sha256'],
                 offset=self.a['size'] - 2, count=1024),
            dict(op='control', client='private-client', action='enqueue', rev=0, track=self.a['id']),
            dict(op='control', client='private-client', action='clear', rev=0),
            dict(op='control', client='private-client', action=['private-action'], rev=1),
            dict(op=['private-op']),
        ]
        frames = b''.join(json.dumps(req).encode() + b'\n' for req in requests)
        frames += b'private-malformed\n' + b'!' * 65537
        seen = []
        output = io.StringIO()
        service.serve(self.db, self.channel, io.BytesIO(frames), output,
                      observer=lambda *args: seen.append(args))
        lines = output.getvalue().splitlines(keepends=True)
        self.assertEqual(len(lines), 10)
        self.assertEqual([row[-1] for row in seen], [len(line) for line in lines[2:]])
        self.assertEqual([row[:-1] for row in seen], [
            ('search', 'unknown', None, 0),
            ('read', 'unknown', None, 2),
            ('control', 'enqueue', None, 0),
            ('control', 'clear', 'changed', 0),
            ('control', 'unknown', 'invalid', 0),
            ('unknown', 'unknown', 'invalid', 0),
            ('unknown', 'unknown', 'invalid', 0),
            ('unknown', 'unknown', 'invalid', 0),
        ])

    def test_observer_failure_preserves_wire_and_unexpected_errors_are_private(self):
        frames = b'{"op":"search"}\ninvalid\n'
        expected, output = io.StringIO(), io.StringIO()
        service.serve(self.db, self.channel, io.BytesIO(frames), expected)
        broken = mock.Mock(side_effect=OSError('private-sink'))
        service.serve(self.db, self.channel, io.BytesIO(frames), output, observer=broken)
        self.assertEqual(broken.call_count, 2)
        self.assertEqual(output.getvalue(), expected.getvalue())
        observed = mock.Mock()
        output = io.StringIO()
        with mock.patch.object(service, 'handle', side_effect=Exception('private-exception')):
            service.serve(self.db, self.channel, io.BytesIO(b'{"op":"state"}\n'),
                          output, observer=observed)
        self.assertEqual(output.getvalue(), '{"ok":false,"error":"unavailable"}\n')
        observed.assert_called_once_with('state', 'unknown', 'internal', 0, len(output.getvalue()))
