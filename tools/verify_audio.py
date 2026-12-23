"""Read back the synthetic corpus through MPX and compare two independent decoders.

Runs on macOS. No paths, original media, raw tags or identifying digests are logged.
"""
import base64
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time
import wave


def require(ok, message):
    if not ok:
        raise ValueError(message)


def compare(original, fetched, bits, rate, channels):
    out = fetched.with_suffix('.wav')
    subprocess.run(['afconvert', '-f','WAVE','-d',f'LEI{bits}',fetched,out],check=True)
    reference = subprocess.check_output(['ffmpeg','-v','error','-nostdin','-i',original,
                                         '-map','0:a:0','-f',f's{bits}le','pipe:1'])
    with wave.open(str(out),'rb') as f:
        require((f.getsampwidth()*8, f.getframerate(), f.getnchannels()) ==
                (bits,rate,channels), 'Format changed')
        require(f.readframes(f.getnframes())==reference,'PCM mismatch')
        return f.getnframes()


def stats(values):
    return {'n':len(values),'p50_ms':round(statistics.median(values),2),
            'p95_ms':round(sorted(values)[(len(values)*95-1)//100],2)}


def run(process):
    def api(op,**kw):
        process.stdin.write((json.dumps(dict(op=op,**kw))+'\n').encode())
        process.stdin.flush()
        res=json.loads(process.stdout.readline(16*1024*1024))
        require(res['ok'],'Server failure')
        return res['result']
    media=Path('.local/demo')
    originals={hashlib.sha256(p.read_bytes()).hexdigest():p for p in media.glob('*/*')
               if p.suffix in ('.wav','.flac','.mp3')}
    tracks=api('search')['items']
    require(len(tracks)==len(originals)==8,'Run only against a fresh eight-track demo library')
    elapsed=[]
    frames=0
    report={'verified_files':0,'verified_flac':0,'bytes':0}
    with tempfile.TemporaryDirectory() as tmp:
        for i,item in enumerate(tracks):
            original=originals.pop(item['sha256'])
            path=Path(tmp)/f'{i}{original.suffix}'
            with path.open('wb') as f:
                while f.tell()<item['size']:
                    t=time.perf_counter()
                    result=api('read',track=item['id'],offset=f.tell(),count=524288,sha256=item['sha256'])
                    block=base64.b64decode(result['data'],validate=True)
                    elapsed.append((time.perf_counter()-t)*1000)
                    require(len(block)==min(524288,item['size']-f.tell()),'Truncated payload')
                    f.write(block)
            require(hashlib.sha256(path.read_bytes()).hexdigest()==item['sha256'],'Transfer changed')
            report['verified_files']+=1
            report['bytes']+=item['size']
            if item['mime']=='audio/flac':
                info=item['audio']
                frames+=compare(original,path,info['bits'],info['sample_rate'],info['channels'])
                report['verified_flac']+=1
    require(report['verified_flac']==6,'Missing FLAC')
    search=[]
    for i in range(80):
        t=time.perf_counter()
        api('search',query=['Lume','Mer','day','phase','missing'][i%5])
        search.append((time.perf_counter()-t)*1000)
    print(json.dumps(dict(report,verified_stereo_frames=frames,read_range=stats(elapsed),lookup=stats(search))))


if __name__=='__main__':
    cmd=sys.argv[1:] or [sys.executable,'-m','mpx','serve']
    with subprocess.Popen(cmd,stdin=subprocess.PIPE,stdout=subprocess.PIPE) as p:
        try:
            run(p)
        finally:
            p.stdin.close()
