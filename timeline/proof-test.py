import json,subprocess,tempfile,sys,csv,os
from pathlib import Path as P
with tempfile.TemporaryDirectory() as tmp:
 d=P(tmp);src=d/'input';key=d/'key';key.write_text(os.urandom(32).hex());key.chmod(0o600)
 w=csv.writer(sys.stdout);w.writerow(['writer','case','expected','result'])
 for name,cmd in [('native',[os.environ.get('DOST_SEAL','./dost-seal'),'pack']),('python',[sys.executable,'-IB','pack.py'])]:
  for case in ['legacy','explicit','foreign','empty','null','external','raw','time']:
   packet=dict(project='demo/task',task_id='case',status='HELD',staged_at='2026-12-30T00:00Z',summary='needlelegacy')
   if case=='explicit':packet['schema']='zeo.proof-packet/v1'
   if case=='foreign':packet['schema']='zeo.proof-packet/v2'
   if case=='null':packet['schema']=None
   if case=='empty':packet['status']=' '
   if case=='time':packet.pop('staged_at');packet['artifacts']=[dict(file='20261230-0000-demo.md')]
   x=dict(now_ts=1800000000,lanes=[dict(slug='a',group='G',commits=[],sessions=[])],proof_packets=[] if case=='external' else [packet])
   src.write_text(('' if case=='raw' else '<script>const DATA = ')+json.dumps(x)+('' if case=='raw' else ';</script>'))
   pkt=d/'packet';pkt.write_text(json.dumps(packet))
   dst=d/(name+case)
   r=subprocess.run(cmd+[src,dst,'--key-file',key]+(['--proof',pkt] if case=='external' else []),capture_output=True)
   good=case in ('legacy','explicit','time')
   assert (r.returncode==0)==good and dst.exists()==good,(case,name,r.stderr)
   if good:
    subprocess.run([os.environ.get('NODE','node'),'proof-test.mjs',dst,key,case],check=True)
   w.writerow([name,case,'accept' if good else 'reject','PASS'])
