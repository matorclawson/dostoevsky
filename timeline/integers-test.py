import json,os,subprocess,sys,tempfile
from pathlib import Path as P
# Proof unknown fields keep integers exactly, at and beyond the safe-integer boundary.
INTS=[2**53-1,2**53,2**53+1,-(2**53)-1,2**63-1,-(2**63),2**64-1]
with tempfile.TemporaryDirectory() as tmp:
 d=P(tmp);key=d/'key';key.write_text(os.urandom(32).hex());key.chmod(0o600)
 packet=dict(schema='zeo.proof-packet/v1',project='demo/task',task_id='case',status='HELD',staged_at='2026-12-30T00:00:00Z',extra={'nested':[INTS,0.125,'9007199254740993']})
 src=d/'in';src.write_text(json.dumps(dict(now_ts=1800000000,lanes=[dict(slug='a',group='G',commits=[],sessions=[])],proof_packets=[packet])))
 original=src.read_text()
 for name,cmd in [('native',[os.environ.get('DOST_SEAL','./dost-seal'),'pack']),('python',[sys.executable,'-IB','pack.py'])]:
  src.write_text(original)
  out=d/name
  subprocess.run(cmd+[src,out,'--key-file',key],check=True,capture_output=True)
  subprocess.run([os.environ.get('NODE','node'),'integers-test.mjs',out,key,json.dumps([str(i) for i in INTS])],check=True)
  for bad in [str(2**64),str(-(2**63)-1),'1e400','-1e400','1e-400','-0.'+'0'*400+'1','NaN','Infinity']:
   text=src.read_text().replace('0.125',bad)
   (d/'bad').write_text(text);(d/'bad.json').write_text(json.dumps(packet).replace('0.125',bad))
   for i,args in enumerate([[d/'bad'],[src,'--proof',d/'bad.json']]):
    refused=d/f'{name}-refused-{i}'
    result=subprocess.run(cmd+[args[0],refused,'--key-file',key,*args[1:]],capture_output=True,text=True)
    assert result.returncode!=0,(name,bad,i)
    if i==1 and (name=='python' or bad not in ('NaN','Infinity')):
     assert 'proof.number' in result.stderr and str(d/'bad.json') in result.stderr,(name,bad,result.stderr)
    assert not refused.exists()
  if name in ('python','native'):
   malformed=d/'malformed.json';malformed.write_text('{bad json')
   refused=d/f'{name}-malformed'
   result=subprocess.run(cmd+[src,refused,'--key-file',key,'--proof',malformed],capture_output=True,text=True)
   assert result.returncode!=0 and 'proof.number' not in result.stderr and not refused.exists()
  src.write_text(src.read_text().replace('0.125','[0.0,-0.0,0e-400,5e-324,0.125]',1))
  subprocess.run(cmd+[src,d/f'{name}-zeros','--key-file',key],check=True,capture_output=True)
  subprocess.run([os.environ.get('NODE','node'),'integers-test.mjs',d/f'{name}-zeros',key,json.dumps([str(i) for i in INTS]),'zeros'],check=True)
  src.write_text(original.replace('0.125','[0.1,9007199254740993.0,-9007199254740993.0,1.00000000000000011102230246251565404236316680908203125,1.00000000000000033306690738754696212708950042724609375,2.2250738585072014e-308,1.7976931348623157e308]',1))
  subprocess.run(cmd+[src,d/f'{name}-decimals','--key-file',key],check=True,capture_output=True)
  subprocess.run([os.environ.get('NODE','node'),'integers-test.mjs',d/f'{name}-decimals',key,json.dumps([str(i) for i in INTS]),'decimals'],check=True)
  print(name,'PASS')
