from pathlib import Path
import tempfile,json,subprocess,sys,hashlib
old=Path(sys.argv[1]).resolve()
assert hashlib.sha256(old.read_bytes()).hexdigest()=='87d345bd21c2ddaf4a7c7806b8c73a6c8447b9b38723c022fbc43c7666744dd3'
print('writer,reader,comparisons,status',flush=True)
with tempfile.TemporaryDirectory() as tmp:
 d=Path(tmp)
 records=[dict(sha=f'{i:09x}',ts=1700000000-i,subject='alpha beta gamma delta epsilon theta '+('zulu zebra '*6 if i>11900 else 'zulu zebra ')+('rare' if i%5==0 else '')) for i in range(12000)]
 (d/'x').write_text(json.dumps(dict(now_ts=1700000000,lanes=[dict(slug='demo',group='G',sessions=[],commits=records)])))
 for name,wr in [('592b',old),('candidate','./dost-seal')]:
  subprocess.run([wr,'pack',d/'x',d/name,'--new-key',d/(name+'.key')],check=True,stdout=subprocess.DEVNULL)
  subprocess.run(['node','cross.mjs',d/name,d/(name+'.key'),name],check=True)
