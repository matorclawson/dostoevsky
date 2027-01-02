#!/usr/bin/env python3
import argparse,base64,collections,datetime as dt,getpass,hashlib,json,math,os,pathlib,re,secrets,struct,subprocess,tempfile,unicodedata
P=pathlib.Path
def enc(x):return json.dumps(x,separators=(',',':'),ensure_ascii=False,allow_nan=False).encode()
def tokens(s):return re.findall(r'[^\W_]+',unicodedata.normalize('NFKC',s).lower())
# Input numbers are kept exactly or refused, with the same bounds as the native writer.
class NumberError(ValueError):pass
def integer(s):
 n=int(s)
 if not -2**63<=n<2**64:raise NumberError('integer outside -2^63..2^64-1')
 return n
def finite(s):
 n=float(s)
 if not math.isfinite(n) or not n and re.search('[1-9]',re.split('[eE]',s)[0]):raise NumberError('number out of range')
 return n
def constant(s):raise NumberError('not a JSON number')
class DuplicateKeyError(ValueError):pass
def unique_object(pairs):
 result={}
 for key,value in pairs:
  if key in result:raise DuplicateKeyError('duplicate JSON object key')
  result[key]=value
 return result
STRICT=dict(parse_int=integer,parse_float=finite,parse_constant=constant,object_pairs_hook=unique_object)
def readkey(path):
 s=P(path).read_text().strip()
 k=bytes.fromhex(s) if re.fullmatch('[0-9A-Fa-f]{64}',s) else base64.b64decode(s+'='*(-len(s)%4),altchars=b'-_',validate=True)
 if len(k)!=32 or not any(k):raise ValueError('invalid key')
 return k
def proof_error(code,field,origin):
 return ValueError(code+' '+json.dumps(dict(field=field,origin=origin)))
def load(path,repos=(),extra=(),proof=(),assets=None,origins=None):
 if origins is None:origins=[]
 s=P(path).read_text()
 try:x=json.JSONDecoder(**STRICT).raw_decode(s.split('const DATA = ',1)[1] if 'const DATA = ' in s else s.lstrip())[0]
 except DuplicateKeyError:raise ValueError('input.duplicate-key '+json.dumps(dict(kind='raw' if s.lstrip().startswith('{') else 'embedded',path=str(path)))) from None
 x.setdefault('open_cards',[]);x.setdefault('source_texts',{})
 if 'proof_packets' in x and not isinstance(x['proof_packets'],list):raise ValueError('invalid proof_packets array')
 if origins is not None:
  origins.extend(dict(kind='raw' if s.lstrip().startswith('{') else 'embedded',path=str(path),index=i) for i in range(len(x.get('proof_packets',[]))))
 if not s.lstrip().startswith('{'):
  for i,a in enumerate(x.get('proof_packets',[])):
   if isinstance(a,dict) and 'schema' not in a:
    if 'schema_inferred' in a:raise proof_error('proof.provenance','schema_inferred',origins[i])
    for field in ('project','task_id','status'):
     if not isinstance(a.get(field),str) or not a[field].strip():raise proof_error('proof.field',field,origins[i])
    a.update(schema='zeo.proof-packet/v1',schema_inferred=True)
 x.setdefault('proof_packets',[])
 for f in proof:
  origin=dict(kind='proof',path=str(f))
  try:a=json.loads(P(f).read_text(),**STRICT)
  except NumberError:raise proof_error('proof.number','number',origin) from None
  except DuplicateKeyError:raise ValueError('input.duplicate-key '+json.dumps(origin)) from None
  x['proof_packets'].append(a);origins.append(origin)
 if len({l['slug'] for l in x['lanes']})!=len(x['lanes']):raise ValueError('duplicate lane')
 lanes={l['slug']:l for l in x['lanes']}
 for spec in repos:
  slug,repo=spec.split('=',1)
  l=lanes.setdefault(slug,dict(slug=slug,group='Git',commits=[],sessions=[]))
  if subprocess.check_output(["git","-C",repo,"rev-parse","--is-shallow-repository"]).strip()!=b"false":raise ValueError("shallow repository for "+slug)
  raw=subprocess.check_output(['git','-C',repo,'log','--all','--format=%H%x00%ct%x00%an%x00%P%x00%s','--no-show-signature'])
  found=[]
  for line in raw.decode().split('\n'):
   if not line:continue
   sha,t,author,parents,title=line.split('\0',4)
   found.append(dict(sha=sha,ts=int(t),author=author,merge=len(parents.split())>1,subject=title))
  by=collections.defaultdict(list)
  for c in found:by[c['sha'][:7]].append(c['sha'])
  for c in l['commits']:
   matches=[h for h in (by[c['sha'][:7]] if len(c['sha'])>=7 else [a['sha'] for a in found]) if h.startswith(c['sha'])]
   if len(matches)>1:raise ValueError('ambiguous commit')
   if not matches:found.append(c)
  l['commits']=found
 for path in extra:
  for line_no,s in enumerate(P(path).read_text().splitlines(),1):
   try:r=json.loads(s,**STRICT)
   except DuplicateKeyError:
    raise ValueError('input.duplicate-key '+json.dumps(dict(kind='extra',path=str(path),line=line_no))) from None
   except NumberError:
    # Parse only the envelope with inert numeric values to distinguish proof records.
    try:envelope=json.loads(s,parse_int=lambda _:None,parse_float=lambda _:None,parse_constant=lambda _:None)
    except (ValueError,TypeError):raise
    if isinstance(envelope,dict) and envelope.get('kind')=='proof':
     raise proof_error('proof.number','number',dict(kind='extra',path=str(path),line=line_no)) from None
    raise
   kind=r['kind'];v=r['value']
   if kind=='session':lanes[r['lane']]['sessions'].append(v)
   elif kind=='card':x['open_cards'].append(v);lanes[r['lane']].setdefault('open_card_ids',[]).append(v['hex6'])
   elif kind=='proof':
    x['proof_packets'].append(v)
    if origins is not None:origins.append(dict(kind='extra',path=str(path),line=line_no))
   elif kind=='paper':x['source_texts'][r['href']]=v
   else:raise ValueError('unrecognized extra record')
 x['lanes']=list(lanes.values())
 for i,a in enumerate(x['proof_packets']):
  if not isinstance(a,dict) or a.get('schema')!='zeo.proof-packet/v1':raise proof_error('proof.schema','schema',origins[i])
  for field in ('project','task_id'):
   if not isinstance(a.get(field),str) or not a[field].strip():raise proof_error('proof.field',field,origins[i])
  name=a['project'].split('/')[0]
  if not name.strip() or len(name.encode())>256 or re.search(r'[\x00-\x1f\x7f-\x9f]',name):raise proof_error('proof.project','project',origins[i])
 for name in sorted({a['project'].split('/')[0] for a in x['proof_packets']}-{l['slug'] for l in x['lanes']}):
  print('Added evidence lane for unbound proof',file=__import__('sys').stderr)
  x['lanes'].append(dict(slug=name,group='Evidence',commits=[],sessions=[]))
 if not x['lanes']:raise ValueError('invalid lanes')
 if assets:
  base=P(assets).resolve(strict=True)
  def asset(name,digest=None):
   if not name or '://' in name:return
   f=(base/name).resolve()
   if P(name).is_absolute() or not f.is_relative_to(base):raise ValueError('asset escape')
   if not f.is_file():return
   data=f.read_bytes()
   if digest and hashlib.sha256(data).hexdigest()!=digest:raise ValueError('artifact hash mismatch')
   return data
  for packet in x['proof_packets']:
   for a in packet.get('artifacts',[]):
    f=a['file']
    if f.endswith(('.md','.txt')) and a.get('sha256'):
     b=asset(f,a['sha256'])
     if b is not None:x['source_texts'][f]=b.decode()
  for card in x['open_cards']+x.get('closed_cards',[]):
   for a in card.get('sources',[]):
    if a.get('kind')!='image':continue
    f=a['href'];b=asset(f,a.get('sha256'))
    if b is None:continue
    if len(b)>8388608 or not (b.startswith((b'\x89PNG\r\n\x1a\n',b'\xff\xd8\xff')) or b[:4]==b'RIFF' and b[8:12]==b'WEBP'):raise ValueError('invalid image')
    x.setdefault('_images',{})[f]=b
 return x
def stamp(s):
 d=dt.datetime.fromisoformat(s.replace('Z','+00:00'))
 if not d.tzinfo:raise ValueError('timezone missing')
 return d
def bindings(x,origins=None):
 import sys
 from decimal import Decimal
 by=collections.defaultdict(list);owned={};latest={}
 for l in x['lanes']:
  for h in l.get('open_card_ids',[])+l.get('closed_card_ids',[]):by[h].append(l['slug'])
 slugs=[l['slug'] for l in x['lanes']]
 def lane(a,choices):
  name=a['project'].split('/')[0]
  if name in (choices or slugs):return name
  if choices:return choices[0]
  if name not in slugs:
   slugs.append(name);x['lanes'].append(dict(slug=name,group='Evidence',commits=[],sessions=[]))
  return name
 for a in x['open_cards']+x.get('closed_cards',[]):
  h=a['hex6']
  if h in owned:raise ValueError('duplicate card')
  owned[h]=(lane(a,by[h]),int(stamp(a['opened']).timestamp()),'card',a)
 for proof_index,a in enumerate(x.get('proof_packets',[])):
  if a['schema']!='zeo.proof-packet/v1':raise ValueError('invalid proof')
  k=(a['project'],a['task_id'])
  if ('staged_at' not in a or a['staged_at']=='') and 'staged_at_source' in a:
   raise proof_error('proof.provenance','staged_at_source',origins[proof_index] if origins is not None else None)
  try:
   if 'staged_at' not in a or a['staged_at']=='':
    names=(b.get('file') for b in a['artifacts'] if isinstance(b,dict))
    newest=max(m[0] for name in names if isinstance(name,str) for m in [re.match(r'^[0-9]{8}-[0-9]{4}',P(name).name)] if m)
    a=dict(a,staged_at=dt.datetime.strptime(newest,'%Y%m%d-%H%M').isoformat()+'Z',staged_at_source='artifact_filename')
   value=a['staged_at']
   if not re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}(?::[0-9]{2}(?:[.,][0-9]+)?)?(?:Z|[+-][0-9]{2}:[0-9]{2})',value):raise ValueError('invalid proof timestamp')
   zone=re.search(r'([+-])([0-9]{2}):([0-9]{2})$',value)
   if zone and (int(zone[2])>=24 or int(zone[3])>=60):raise ValueError('invalid proof offset')
   t=stamp(value);frac=re.search(r'T\d\d:\d\d:\d\d[.,](\d+)',value)
   seconds=(t.toordinal()-dt.date(1970,1,1).toordinal())*86400+t.hour*3600+t.minute*60+t.second-int(t.utcoffset().total_seconds())
   if not 0<=seconds<99999999999:raise ValueError('proof time outside archive range')
  except (KeyError,TypeError,ValueError,OverflowError):
   raise proof_error('proof.time','staged_at',origins[proof_index] if origins is not None else None) from None
  order=(seconds,Decimal('0.'+frac[1][:9]) if frac else 0)
  if k in latest:
   old_order,old_a,old_index=latest[k]
   if order<=old_order:
    print('proof superseded: '+json.dumps(dict(index=proof_index,by=old_index,project=a['project'],task_id=a['task_id'],staged_at=a['staged_at'],origin=origins[proof_index] if origins is not None else None,replaced_by=origins[old_index] if origins is not None else None)),file=sys.stderr)
    continue
   print('proof superseded: '+json.dumps(dict(index=old_index,by=proof_index,project=old_a['project'],task_id=old_a['task_id'],staged_at=old_a['staged_at'],origin=origins[old_index] if origins is not None else None,replaced_by=origins[proof_index] if origins is not None else None)),file=sys.stderr)
  latest[k]=(order,a,proof_index)
 print(f"proofs: read {len(x.get('proof_packets',[]))}, published {len(latest)}, superseded {len(x.get('proof_packets',[]))-len(latest)}",file=sys.stderr)
 events=collections.defaultdict(list)
 for l,t,k,a in owned.values():
  events[l].append((t,k,a))
  for sl in dict.fromkeys(by[a['hex6']]):
   if sl!=l:events[sl].append((t,'card_ref',a['hex6']))
 for (t,_),a,_ in latest.values():events[lane(a,[])].append((t,'proof',a))
 return events
def month(ts):
 d=dt.datetime.fromtimestamp(ts,dt.timezone.utc);return d.year*12+d.month-1
def pack(x,out,key,salt=None,origins=None):
 if len(key)!=32 or not any(key):raise ValueError('key required')
 salt=salt or secrets.token_bytes(16)
 header=b'DOSTENC1'+struct.pack('<I',1)+salt
 pages=[None]; index={}; post=collections.defaultdict(bytearray); total=n=0
 def add(section,b):
  if len(b)>16364:raise ValueError('page too large')
  pages.append((section,b));return len(pages)-1
 def groups(items,maxlen=16364):
  a=[];sz=2
  for v in items:
   z=len(enc(v))+1
   if sz+z>maxlen:
    if not a:raise ValueError('oversize item')
    yield a;a=[];sz=2
   a.append(v);sz+=z
  if a:yield a
 def tree(items):
  level=0
  while True:
   refs=[]
   for chunk in groups(items,16330):
    refs.append([chunk[-1][0],add(2,enc([level,chunk]))])
   if len(refs)==1:return refs[0][1]
   if len(refs)>=len(items):raise ValueError('tree fanout')
   items=refs;level+=1
 extra_events=bindings(x,origins)
 for f,b in x.get('_images',{}).items():
  off=len(pages)
  for j in range(0,len(b),16364):add(5,b[j:j+16364])
  index['i'+f]=[off,len(pages)-off]
 reg=[];cards=[];proofs=[];buckets={};latest=x['now_ts'];first=latest;counts=collections.Counter()
 for i,l in enumerate(x['lanes']):
  slug=l['slug'];c=l['commits'];ss=l['sessions'];reg.append([slug,l['group'],len(c),len(ss)])
  events=[(a['ts'],'commit',a) for a in c]+[(a['ended_ts'],'session',a) for a in ss]
  events.extend(extra_events[slug])
  items=[]
  for t,k,v in sorted(events,key=lambda e:-e[0]):
   latest=max(latest,t);first=min(first,t);counts[k]+=1
   for zoom,num in [('1h',t//3600),('6h',t//21600),('Day',t//86400),('Week',(t+259200)//604800),('Month',month(t))]:
    b=buckets.setdefault((zoom,num//24),{}).setdefault(i,{}).setdefault(num%24,[0,0,0,0])
    b[0 if k=='commit' else 2 if k=='session' else 3]+=1
    if k=='commit' and v.get('merge'):b[1]+=1
   items.append([i,t,k,v])
  if i==0:
   for href,body in x['source_texts'].items():
    items.append([-1,0,'paper',dict(path=href,body=body)]);counts['paper']+=1
  timekeys=[]
  for e in items:
   if len(enc(e))>13000:
    body=enc(e[3]);off=len(pages)
    for j in range(0,len(body),16364):add(5,body[j:j+16364])
    e.append([off,len(pages)-off])
  def slim(e):return e if len(e)==4 else e[:3]+[None,e[4]]
  pos=0
  for group in groups(map(slim,items)):
   page=add(1,enc(group))
   timekeys.append([f'{99999999999-group[-1][1]:011}-{page:010}',page])
   for slot,g in enumerate(group):
    lane,t,k,v=items[pos][:4];pos+=1
    if k=='card_ref':continue
    if k=='card':index['r'+v['hex6']]=[page,slot];cards.append([-t,page,slot])
    if k=='proof':proofs.append([-t,page,slot])
    if k=='paper':index['p'+v['path']]=[page,slot]
    fields=' '.join(str(q) for q in v.values() if isinstance(q,str)) if k!='card' else enc(v).decode()
    ts=tokens(fields+' '+(slug if lane>=0 else '')+' '+k)
    if k=='commit' and len(v['sha'])>9:ts.extend([v['sha'][:7],v['sha'][:9]])
    n+=1;total+=len(ts)
    for term,tf in collections.Counter(ts).items():
     post[term].extend(struct.pack('<IIII',page,slot,tf,len(ts)))
  if timekeys:reg[-1].extend([tree(timekeys),timekeys[-1][1]])
 for prefix,records in [('c',cards),('f',proofs)]:
  for j,(_,page,slot) in enumerate(sorted(records)):index[prefix+str(j).zfill(10)]=[page,slot]
 for (zoom,tile),values in buckets.items():
  a=len(pages)
  for g in groups(list(values.items())):add(3,enc(g))
  index[f'z{zoom}/{tile}']=[a,len(pages)]
 start=len(pages);buf=bytearray();meta=bytearray();refs=[]
 for term in sorted(post):
  lst=post[term];df=len(lst)//16
  wide=any(j>255 or f>255 or d>65535 for p,j,f,d in struct.iter_unpack('<IIII',lst))
  if wide and len(buf)%16:buf.extend(bytes(8))
  keyname='t'+term if len(term.encode())<=1024 else 'h'+hashlib.sha256(term.encode()).hexdigest()
  if keyname in index:raise ValueError('term key collision')
  ref=index[keyname]=[start+len(buf)//16352,len(buf)%16352,df,16 if wide else 8]
  if df>=256:
   refs.append((ref,len(meta)))
   for j in range(0,len(lst),2048):
    rows=list(struct.iter_unpack('<IIII',lst[j:j+2048]))
    a,z=rows[0],rows[-1];tf=max(x[2] for x in rows);dl=min(x[3] for x in rows)
    flag=int(all(x[2]==tf and x[3]==dl for x in rows))<<31
    meta.extend(struct.pack('<IIIIII',a[0],a[1]|flag,z[0],z[1],tf,dl))
  if wide:buf.extend(lst)
  else:
   for row in struct.iter_unpack('<IIII',lst):buf.extend(struct.pack('<IBBH',*row))
  lst.clear()
 for j in range(0,len(buf),16352):add(4,bytes(buf[j:j+16352]))
 for ref,pos in refs:ref.extend([len(pages)+pos//16344,pos%16344])
 for j in range(0,len(meta),16344):add(5,bytes(meta[j:j+16344]))
 directory=tree(sorted(index.items(),key=lambda v:v[0].encode('utf-8')))
 ctx=secrets.token_bytes(16)+struct.pack('<QQ',1,n)
 root=dict(schema='zeo.timeline/v7',context=ctx.hex(),pages=len(pages),lanes=reg,counts=counts,lo=first,hi=latest,n=n,avg=total/max(1,n),tree=directory)
 pages[0]=(0,enc(root))
 if len(pages[0][1])>16364:raise ValueError('root too large')
 with tempfile.NamedTemporaryFile(dir=out.parent,delete=False) as f:
  try:
   with subprocess.Popen([P(__file__).resolve().with_name('dost-seal')],stdin=subprocess.PIPE,stdout=f) as p:
    p.stdin.write(key+header+ctx+struct.pack('<I',len(pages)))
    for typ,v in pages:
     if len(v)>16364:raise ValueError("oversize page")
     p.stdin.write(struct.pack('<II',typ,len(v))+v.ljust(16364,b'\0'))
    p.stdin.close()
    if p.wait():raise RuntimeError('seal failed')
   os.fsync(f.fileno())
   if os.fstat(f.fileno()).st_size!=28+16384*len(pages):raise ValueError('size')
   os.link(f.name,out)
  finally:os.unlink(f.name)
 return dict(counts=counts,lanes=len(reg),terms=len(post),pages=len(pages),bytes=out.stat().st_size)
if __name__=='__main__':
 a=argparse.ArgumentParser();a.add_argument('input');a.add_argument('output',type=P)
 a.add_argument('--proof',action='append',default=[]);a.add_argument('--asset-dir')
 a.add_argument('--repo',action='append',default=[]);a.add_argument('--extra',action='append',default=[])
 g=a.add_mutually_exclusive_group(required=True);g.add_argument('--key-file');g.add_argument('--new-key');g.add_argument('--passphrase',action='store_true')
 o=a.parse_args();salt=secrets.token_bytes(16)
 if o.passphrase:
  s=getpass.getpass('New passphrase (12+ characters) ')
  if len(s)<12 or s!=getpass.getpass('Confirm '):raise SystemExit('invalid passphrase')
  key=hashlib.pbkdf2_hmac('sha256',s.encode(),salt,600000)
 elif o.new_key:
  key=secrets.token_bytes(32)
  with os.fdopen(os.open(o.new_key,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600),'w') as f:f.write(key.hex()+'\n')
 else:key=readkey(o.key_file)
 origins=[]
 print(json.dumps(pack(load(o.input,o.repo,o.extra,o.proof,o.asset_dir,origins),o.output,key,salt,origins)))
