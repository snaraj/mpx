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
        write_wav(self.one,3300)
        write_wav(self.two,3200)
        original=catalog.metadata.probe
        def fail_second(f,suffix):
            if os.fstat(f.fileno()).st_size==self.two.stat().st_size:
                raise OSError('interrupted')
            return original(f,suffix)
        with mock.patch.object(catalog.metadata,'probe',fail_second):
            with self.assertRaises(OSError):
                catalog.scan(self.db,self.root)
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])
        with self.assertRaises(OSError):
            catalog.scan(self.db,self.root/'unmounted')
        self.assertEqual(catalog.lookup(self.db)['items'],[self.a,self.b])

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
