"""Synthetic index workload only. No personal media, no network and no persistent DB."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import resource
import statistics
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from mpx.catalog import connect,lookup

def rows(n):
    for i in range(n):
        album=i//11
        artist=album%2003
        edition='First pressing' if album%5 else 'Remaster'
        title='Murmur '+str(i)
        artist=f'Soloist {artist}'
        release=f'Volume {album}'
        year=str(1950+album%77)
        genre=['Jazz','Ambient','Folk','Classical','Rock'][album%5]
        yield (f'{i:032x}',f'album{album}/{i}.flac',f'{i:064x}',title,artist,release,artist,year,edition,
               f'{album:032x}',i%11+1, json.dumps({'genre':[genre],'title':[title],'artist':[artist]}),
               ' '.join([title,artist,release,year,edition,genre]))

def measure(n,repeats):
    with TemporaryDirectory() as tmp, closing(connect(Path(tmp)/'bench.db')) as db:
        begin=perf_counter()
        with db:
            db.executemany("""INSERT INTO copies(id,path,sha256,title,artist,album,album_artist,year,edition,
              release,track_no,tags,search,disc_no,sig,folder_sig,present,cover,size,mime,audio)
              VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,1,'x','',1,NULL,21000000,'audio/flac',
              '{"channels":2,"bits":16,"codec":"flac","sample_rate":44100,"duration":220}')""",rows(n))
        result={'rows':n,'synthetic_insert_seconds':round(perf_counter()-begin,3),
                'db_mib':round(db.execute('PRAGMA page_count').fetchone()[0]*db.execute('PRAGMA page_size').fetchone()[0]/2**20,1)}
        for label,query in [('browse',''),('common','murmur'),('selective','soloist 183'),('miss','velvet')]:
            samples=[]
            for j in range(repeats):
                t=perf_counter()
                lookup(db,query,after=(n*j//(2*repeats)))
                samples.append((perf_counter()-t)*1000)
            result[label]=[round(statistics.median(samples),3),round(sorted(samples)[(len(samples)*95-1)//100],3)]
        rss=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        result['peak_rss_mib']=round(rss/(2**20 if sys.platform=='darwin' else 1024),1)
        print(json.dumps(result),flush=True)

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('sizes',nargs='*',type=int,default=[10000,100000])
    p.add_argument('--repeats',type=int,default=40)
    opt=p.parse_args()
    for count in opt.sizes:measure(count,opt.repeats)
