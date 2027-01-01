const td=new TextDecoder('utf-8',{fatal:true}), bytes64=s=>Uint8Array.from(atob(s.replaceAll('-','+').replaceAll('_','/')),c=>c.charCodeAt(0)),unhex=s=>Uint8Array.from(s.match(/../g),x=>parseInt(x,16));
function check(v){if(!v)throw Error('Unlock failed or archive invalid')}
const W='WASM_BASE64';
// Integers outside the IEEE-754 safe range come back as BigInt, never rounded.
// Without source text, look at the number tokens: only an integer literal can lose digits.
const parseExact=text=>{
 if(!/\d{16}/.test(text))return JSON.parse(text)
 const roundsInteger=text=>(text.match(/"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g)||[]).some(t=>/^-?\d+$/.test(t)&&!Number.isSafeInteger(Number(t)))
 let rounds
 return JSON.parse(text,(k,v,c)=>{
  if(typeof v!=='number'||!Number.isInteger(v)||Number.isSafeInteger(v))return v
  if(c!==undefined)return /^-?\d+$/.test(c.source)?BigInt(c.source):v
  if(rounds??=roundsInteger(text))throw new Error('This browser cannot read large integers exactly')
  return v
 })
}
class DostEncryptedArchive{
 constructor(file,cap=128){check(Number.isInteger(cap)&&cap>0&&cap<=128);this.pending=new Map;this.filtered=this.virtual=this.probeRuns=this.conditional=this.ta=this.seeded=this.crossReads=this.merged=0;this.batch=Math.min(16,cap);this.certified=this.probes=this.leadScored=this.rejected=0;this.bytes=this.skips=this.scored=0;this.cap=cap;this.ranks=new Map;this.file=file;this.cache=new Map;this.reads=0;this.hits=0;this.stop=new AbortController}
 async read(a,n){
  let b;
  if(this.file){this.size=this.file.size;b=await this.file.slice(a,a+n).arrayBuffer()}
  else{
   let h={Range:'bytes='+a+'-'+(a+n-1)};
   if(this.tag)h['If-Match']=this.tag;
   let r=await fetch('./zeo-history.dost',{headers:h,cache:'no-store',credentials:'omit',redirect:'error',signal:this.stop.signal});
   let t=r.headers.get('etag'),cr=r.headers.get('content-range')||'',size=Number(cr.split('/')[1]);
   if(r.status!==206||!/^"[^"]+"$/.test(t)||this.tag&&this.tag!==t||this.size&&size!==this.size||!Number.isSafeInteger(size)||cr!=='bytes '+a+'-'+(a+n-1)+'/'+size||r.headers.get('content-encoding')||Number(r.headers.get('content-length'))!==n){await r.body?.cancel();throw Error('Invalid range or changed generation. Reopen the archive.')}
   this.tag=t;this.size=size;b=await r.arrayBuffer()
  }
  check(b.byteLength===n&&!this.stop.signal.aborted);this.bytes+=n;this.reads++;return new Uint8Array(b)
 }
 async unlock(s,pass=false){
  check(!this.e);const h=await this.read(0,28);let key;
  if(pass){
   check(s.length>=12);
   let raw=await crypto.subtle.importKey('raw',new TextEncoder().encode(s),'PBKDF2',false,['deriveBits']);
   key=new Uint8Array(await crypto.subtle.deriveBits({name:'PBKDF2',salt:h.slice(12),hash:'SHA-256',iterations:600000},raw,256))
  }else{ s=s.trim();key=/^[a-f0-9]{64}$/i.test(s)?unhex(s):bytes64(s) }
  check(key.length===32&&key.some(x=>x));
  this.e=(await WebAssembly.instantiate(bytes64(W))).instance.exports;
  this.buf=new Uint8Array(this.e.memory.buffer,this.e.buffer(),16480);
  this.buf.set(key);key.fill(0);this.buf.set(h,32);check(!this.e.init());
  this.r=await this.page(0,0);
  check(['zeo.timeline/v5','zeo.timeline/v6','zeo.timeline/v7','zeo.timeline/v8','zeo.timeline/v9'].includes(this.r.schema)&&/^[0-9a-f]{64}$/.test(this.r.context)&&this.r.pages*16384+28===this.size);
  this.v9=this.r.schema==="zeo.timeline/v9";this.v8=this.v9||this.r.schema==="zeo.timeline/v8";this.v7=this.v8||this.r.schema==="zeo.timeline/v7";this.buf.set(unhex(this.r.context),60);return this.r
 }
 close(){this.stop.abort();this.cache.clear();this.ranks.clear();if(this.e)new Uint8Array(this.e.memory.buffer).fill(0);this.r=this.e=this.buf=null}
 async page(i,s){
  const key=s+'/'+i
  if(this.pending.has(key))return this.pending.get(key)
  if(this.cache.has(key))return this.load(i,s)
  const promise=this.load(i,s);this.pending.set(key,promise)
  try{return await promise}finally{this.pending.delete(key)}
 }
 async load(i,s){
  check(Number.isInteger(i)&&i>=0&&(!i||i<this.r.pages));let id=s+'/'+i;
  if(this.cache.has(id)){this.hits++;let value=this.cache.get(id);this.cache.delete(id);this.cache.set(id,value);return value}
  const data=await this.read(28+i*16384,16384);
  this.buf.set(data,96);let n=this.e.open_page(i,s);check(n>=0);
  let b=this.buf.slice(100,100+n);
  const v=s===4||s===5?b:parseExact(td.decode(b));
  if(this.cache.size>=this.cap)this.cache.delete(this.cache.keys().next().value);
  this.cache.set(id,v);return v
 }
 async lookup(key,tree=this.r.tree,ceil=false){
  const enc=new TextEncoder(),target=this.v7?enc.encode(key):null
  const less=x=>{if(!target)return x<key;let b=enc.encode(x);for(let i=0;i<Math.min(b.length,target.length);i++)if(b[i]!==target[i])return b[i]<target[i];return b.length<target.length}
  for(let depth=0;depth<16;depth++){
   let [level,a]=await this.page(tree,2);
   let lo=0,hi=a.length;
   while(lo<hi){let m=(lo+hi)>>1;if(less(a[m][0]))lo=m+1;else hi=m}
   if(lo===a.length)return;
   if(!level)return ceil||a[lo][0]===key?a[lo][1]:undefined;
   tree=a[lo][1]
  }check(false)
 }
 async doc(p,j){
  let v=(await this.page(p,1))[j];check(v);
  if(v[2]==='card_ref'){
   let [page,slot]=await this.lookup('r'+v[3]);let row=(await this.page(page,1))[slot];check(row[2]==='card');
   const primary=await this.doc(page,slot);check(primary[3].hex6===v[3]);return [v[0],v[1],'card',primary[3]]
  }
  if(v[3]!==null)return v;
  const [start,n]=v[4];let b=new Uint8Array(n*16364),len=0;
  for(let i=0;i<n;i++){let t=await this.page(start+i,5);b.set(t,len);len+=t.length}
  return [...v.slice(0,3),parseExact(td.decode(b.subarray(0,len)))]
 }
 async *events(i,a,b){
  let l=this.r.lanes[i];if(!l[4])return;
  let p=await this.lookup(String(99999999999-(b-1)).padStart(11,'0')+'-',l[4],true);
  for(;p&&p<=l[5];p++){
   let rows=await this.page(p,1);
   for(let j=0;j<rows.length;j++){
    let [lane,t]=rows[j];if(t<a||lane!==i)return;
    if(t<b)yield this.doc(p,j)
   }
  }
 }
 async *spans([p,off,df]){
  let left=df;
  while(left){
   let b=await this.window(p,4,p+Math.floor((off+left*16-1)/16352)),count=Math.min(left,(b.length-off)/16);
   p++;check(count>0&&Number.isInteger(count));this.buf.set(b,100);
   check(!this.e.score_records(b.length,off,count,this.r.n,df,this.r.avg));
   const dv=new DataView(this.buf.slice(100+off,100+off+count*16).buffer);
   yield dv;left-=count;off=0;
  }
 }
 async directoryTerm(t){
  let bytes=new TextEncoder().encode(t)
  if(bytes.length<=1024)return this.lookup('t'+t)
  for(let i=0;i<bytes.length;i+=16364){
   let b=bytes.subarray(i,i+16364);this.buf.set(b,100)
   check(!this.e.term_hash(b.length,i===0,i+b.length===bytes.length))
  }
  let digest=this.buf.slice(100,132)
  return this.lookup('h'+Array.from(digest,b=>b.toString(16).padStart(2,'0')).join(''))
 }
 async window(p,s,last){
  if(this.cache.has(s+'/'+p))return this.page(p,s)
  let count=Math.min(this.batch,last-p+1);check(count>0&&p+count<=this.r.pages)
  const buf=await this.read(28+p*16384,count*16384);
  for(let j=0;j<count;j++){
   this.buf.set(buf.subarray(j*16384,(j+1)*16384),96);let n=this.e.open_page(p+j,s);check(n>=0)
   const id=s+'/'+(p+j);this.cache.delete(id)
   if(this.cache.size>=this.cap)this.cache.delete(this.cache.keys().next().value)
   this.cache.set(id,this.buf.slice(100,100+n))
  }
  return this.cache.get(s+'/'+p)
 }
 async lead(streams,k,top,consider){
  if(!streams.length||streams.some(s=>!s.head))return false
  const pivot=streams.reduce((a,b)=>a.head[1]>=b.head[1]?a:b)
  for(let s of streams){
   const [page,peak,tail,p,j,c]=s.head
   check(Number.isSafeInteger(page)&&page>0&&page<this.r.pages&&peak>=tail&&tail>0&&Number.isFinite(peak)&&
    Number.isInteger(p)&&p>0&&p<this.r.pages&&Number.isInteger(j)&&j>=0&&j<=65535)
   if(s!==pivot&&!(Number.isInteger(c)&&c>=0&&c<6))return false
  }
  const b=await this.page(pivot.head[0],5);check(b.length>=1400&&b.length<=14336&&b.length%14===0)
  const view=new DataView(b.buffer,b.byteOffset,b.length)
  const previous=streams.map(()=>new Map);let missing=0,rest=0
  for(let s of streams){if(s!==pivot)missing+=s.head[1];rest+=s.head[s===pivot?2:1]}
  for(let off=0;off<b.length;off+=14){
   const page=view.getUint32(off,true),j=b[off+4],dl=view.getUint16(off+6,true)
   check(page>0&&page<this.r.pages&&dl>0&&b[off+5]>0)
   let sum=0,index=-1
   for(let s of streams){
    index++;let f=b[off+(s===pivot?5:8+s.head[5])]
    if(f===255&&s!==pivot)return false
    check(f<=dl)
    if(f){
     const cache=previous[index],key=dl*256+f
     let impact=cache.get(key)
     if(impact===undefined){impact=this.e.bm25(this.r.n,s.df,this.r.avg,f,dl);cache.set(key,impact)}
     sum+=impact;this.leadScored++;this.scored++
    }
   }
   consider({page,j,id:page*65536+j},sum)
  }
  const last=top[k-1],first=pivot.head[3]*65536+pivot.head[4]
  if(last&&missing<last.score&&(rest<last.score||(rest===last.score&&first>last.id))){
   this.certified++;return true
  }
  return false
 }
 async point(s,id){
  if(id<s.lo||id>s.hi)return 0
  this.probes++
  let lo=s.i,hi=s.stop
  while(lo<hi){
   const mid=Math.floor((lo+hi)/2),pos=s.o+mid*s.w,page=s.p+Math.floor(pos/16352),off=pos%16352
   if(page!==s.pointPage){
    let b=await this.window(page,4,s.pointPage===page-1?s.last:page)
    s.pointData=new DataView(b.buffer,b.byteOffset,b.length);s.pointPage=page
   }
   const d=s.pointData,j=s.w===8?d.getUint8(off+4):d.getUint32(off+4,true)
   check(j<65536)
   const uid=d.getUint32(off,true)*65536+j
   if(uid<id)lo=mid+1
   else if(uid>id)hi=mid
   else{
    const f=s.w===8?d.getUint8(off+5):d.getUint32(off+8,true)
    const dl=s.w===8?d.getUint16(off+6,true):d.getUint32(off+12,true)
    check(f>0&&f<=dl);this.scored++
    return this.e.bm25(this.r.n,s.df,this.r.avg,f,dl)
   }
  }
  return 0
 }
 // Try the union of retained lists. A missing channel needs a real
 // posting probe. Bound speculative I/O independently of the full scan.
 async threshold(streams,k,top,consider){
  if(!streams.length||streams.some(s=>!s.head&&s.df>=1024)||this.noTA)return false
  const seen=new Set(),selected=new Set(),pages=new Map()
  // Charge every distinct page retained for speculation, even on cache hits.
  // A private map prevents eviction races on readers with tiny caches.
  const gather=async(section,requests)=>{
   const wanted=[...new Set(requests)].filter(p=>!pages.has(section+'/'+p)).sort((a,b)=>a-b)
   if(pages.size+wanted.length>32)return false
   const runs=[]
   for(const p of wanted){
    const key=section+'/'+p
    if(this.cache.has(key)){pages.set(key,this.cache.get(key));continue}
    let r=runs.at(-1)
    if(!r||r.length>=16||p!==r.at(-1)+1)runs.push([p])
    else r.push(p)
   }
   for(let i=0;i<runs.length;i+=8)await Promise.all(runs.slice(i,i+8).map(async r=>{
    check(Number.isInteger(r[0])&&r[0]>0&&r.at(-1)<this.r.pages)
    this.crossReads+=r.length;this.probeRuns++
    const buf=await this.read(28+r[0]*16384,r.length*16384)
    for(let j=0;j<r.length;j++){
     this.buf.set(buf.subarray(j*16384,(j+1)*16384),96)
     const n=this.e.open_page(r[j],section);check(n>=0)
     const key=section+'/'+r[j],data=this.buf.slice(100,100+n)
     pages.set(key,data)
     if(this.cache.size>=this.cap)this.cache.delete(this.cache.keys().next().value)
     this.cache.set(key,data)
    }
   }))
   return true
  }
  const pg=(s,i)=>s.p+Math.floor((s.o+i*s.w)/16352)
  const posting=(s,i)=>{
   const offset=(s.o+i*s.w)%16352,b=pages.get('4/'+pg(s,i))
   const d=new DataView(b.buffer,b.byteOffset+offset,s.w),page=d.getUint32(0,true)
   const j=s.w===8?d.getUint8(4):d.getUint32(4,true)
   const f=s.w===8?d.getUint8(5):d.getUint32(8,true)
   const dl=s.w===8?d.getUint16(6,true):d.getUint32(12,true)
   check(j<65536&&page>0&&page<this.r.pages&&f>0&&f<=dl)
   return {id:page*65536+j,page,j,f,dl}
  }
  const impact=(s,r)=>{this.scored++;return this.e.bm25(this.r.n,s.df,this.r.avg,r.f,r.dl)}
  const small=streams.filter(s=>!s.head)
  if(!await gather(4,small.flatMap(s=>[s.p,s.last])))return false
  for(let s of small){
   s.small=new Map;let peak=0,last=-1
   for(let i=0;i<s.df;i++){
    const row=posting(s,i);check(row.id>last);last=row.id
    const score=impact(s,row);peak=Math.max(peak,score);s.small.set(row.id,score)
   }
   s.head=[null,peak,0,0,0,null,0];this.virtual++
  }
  const loses=(score,id)=>top.length===k&&(score<top[k-1].score||score===top[k-1].score&&id>=top[k-1].id)
  const evaluate=async rows=>{
   const probes=[]
   for(const r of rows){
    if(loses(r.bound,r.id)){this.filtered++;continue}
    for(let x=0;x<streams.length;x++)if(r.parts[x]===null){
     const s=streams[x];probes.push({r,x,s,lo:0,hi:Math.ceil(s.df/128)})
    }
   }
   let pending=probes.slice()
   while(pending.length){
    for(let p of pending){p.mid=Math.floor((p.lo+p.hi)/2);p.pos=p.s.u+p.mid*24;p.page=p.s.m+Math.floor(p.pos/16344)}
    if(!await gather(5,pending.map(p=>p.page)))return false
    const next=[]
    for(const p of pending){
     const b=pages.get('5/'+p.page),v=new DataView(b.buffer,b.byteOffset+p.pos%16344,24),u=i=>v.getUint32(i*4,true)
     check(u(1)<65536&&u(3)<65536&&u(0)>0&&u(2)<this.r.pages)
     const a=u(0)*65536+u(1),z=u(2)*65536+u(3);check(a<=z)
     if(p.r.id<a)p.hi=p.mid
     else if(p.r.id>z)p.lo=p.mid+1
     else{p.first=p.mid*128;p.stop=Math.min(p.first+128,p.s.df);continue}
     if(p.lo<p.hi)next.push(p);else p.r.parts[p.x]=0
    }
    pending=next
   }
   const hits=probes.filter(p=>p.stop)
   if(!await gather(4,hits.flatMap(p=>[pg(p.s,p.first),pg(p.s,p.stop-1)])))return false
   for(const {r,x,s,first,stop} of hits){
    this.probes++;r.parts[x]=0
    let lo=first,hi=stop
    while(lo<hi){
     const m=(lo+hi)>>>1,t=posting(s,m)
     if(t.id<r.id)lo=m+1
     else if(t.id>r.id)hi=m
     else{r.parts[x]=impact(s,t);break}
    }
   }
   for(const {id,page,j,parts,bound} of rows)if(!loses(bound,id)){
    let score=0;for(const v of parts){check(v!==null);score+=v}
    consider({id,page,j},score)
   }
   return true
  }
  for(let s of streams){
   if(s.small)continue
   const [pg,peak,tail,,,c,residual]=s.head
   check(Number.isSafeInteger(pg)&&pg>0&&pg<this.r.pages&&s.m&&s.w===8&&
    Number.isFinite(peak)&&peak>=tail&&tail>0&&(c===null||Number.isInteger(c)&&c>=0&&c<6)&&
    (residual===undefined||Number.isFinite(residual)&&residual>0&&residual<=peak))
  }
  // Higher potential reduction first. Never trust the channel-only residual here.
  const gain=s=>s.head[7]?Infinity:s.head[1]-(s.head[6]??s.head[1])
  for(let pivot of [...streams].sort((a,b)=>gain(b)-gain(a))){
   if(gain(pivot)<=0&&selected.size)break
   const need=[]
   const stage=(page,j,dl,b,at)=>{
    const id=page*65536+j
    if(seen.has(id))return
    seen.add(id)
    const parts=[];let bound=0,missing=false
    for(const s of streams){
     let value=null
     if(s.small)value=s.small.get(id)??0
     else if(b){
      const c=s.head[5],f=s===pivot?b[at+5]:c===null?255:b[at+8+c]
      if(s===pivot||f!==255){check(f<=dl);value=f?impact(s,{f,dl}):0}
     }
     parts.push(value);bound+=value??s.head[1];missing||=value===null
    }
    if(!missing)consider({page,j,id},bound)
    else need.push({id,page,j,bound,parts})
   }
   if(pivot.small){
    for(const id of pivot.small.keys())stage(Math.floor(id/65536),id%65536)
   }else{
    if(!await gather(5,[pivot.head[0]]))return false
    const b=pages.get('5/'+pivot.head[0])
    check(b.length>=1400&&b.length<=14336&&b.length%14===0)
    const d=new DataView(b.buffer,b.byteOffset,b.length)
    for(let at=0;at<b.length;at+=14){
     const p=d.getUint32(at,true),j=b[at+4],dl=d.getUint16(at+6,true)
     check(p>0&&p<this.r.pages&&dl>0&&b[at+5]>0)
     stage(p,j,dl,b,at)
    }
   }
   need.sort((a,b)=>b.bound-a.bound||a.id-b.id)
   for(let i=0;i<need.length;i+=32){
    if(loses(need[i].bound,need[i].id)){this.filtered+=need.length-i;break}
    if(!await evaluate(need.slice(i,i+32)))return false
   }
   // Partition unseen documents into rows with this pivot and rows without.
   if(pivot.head[7]&&top.length===k){
    const [page,slot,items]=pivot.head[7]
    check(Number.isInteger(page)&&page>0&&page<this.r.pages&&Number.isInteger(slot)&&slot>=0&&slot<=65535&&Array.isArray(items)&&items.length<=12)
    const caps=new Map(items)
    let absent=0,omitted=0
    for(const s of streams){
     if(s===pivot){omitted+=s.head[6];continue}
     absent+=s.head[1]
     const upper=caps.get(s.term)??s.head[1]
     check(Number.isFinite(upper)&&upper>=0&&upper<=s.head[1])
     omitted+=upper
    }
    const last=top[k-1]
    if(absent<last.score&&(omitted<last.score||omitted===last.score&&page*65536+slot>last.id)){
     this.conditional++;this.certified++;return true
    }
   }
   selected.add(pivot)
   let bound=0
   for(let s of streams)bound+=selected.has(s)?s.head[6]??s.head[1]:s.head[1]
   if(top.length===k&&bound<top[k-1].score){this.ta++;this.certified++;return true}
  }
  return false
 }
 async ranked(terms,k,top,consider){
  const streams=[],N=this.r.n,avg=this.r.avg,bm=this.e.bm25;
  for(const [index,loc] of (await Promise.all(terms.map(t=>this.directoryTerm(t)))).entries()){
   if(!loc)continue
   let [p,o,df,w,m,u]=loc;
   check(df>0&&df<=N&&(w===8||w===16)&&o%8===0)
   const s={term:terms[index],p,o,df,w,m,u,head:loc[6],last:p+Math.floor((o+df*w-1)/16352),i:0,lo:0,hi:-1}
   streams.push(s)
  }
  if(this.v9&&!this.exhaustive&&!this.noLead){
   if(await this.lead(streams,k,top,consider))return
   if(streams.length>1&&await this.threshold(streams,k,top,consider))return
   this.seeded+=top.length
  }
  let start=0;
  while(true){
   let end=Infinity;
   for(let s of streams){
    if(s.hi<start){
     if(s.i>=s.df){s.lo=Infinity;continue}
     let n=s.m?Math.min(128,s.df-s.i):s.df;
     s.stop=s.i+n;s.values=null
     if(s.m){
      let pos=s.u+s.i/128*24,page=s.m+Math.floor(pos/16344),off=pos%16344
      if(s.mp!==page){
       let b=await this.window(page,5,s.m+Math.floor((s.u+Math.ceil(s.df/128)*24-1)/16344))
       s.view=new DataView(b.buffer,b.byteOffset,b.length);s.mp=page
      }
      let v=i=>s.view.getUint32(off+i*4,true)
      check((this.v8?v(1):(v(1)&0x7fffffff))<=65535&&v(3)<=65535&&v(0)<this.r.pages&&v(2)<this.r.pages)
      s.lo=v(0)*65536+(v(1)&65535);s.hi=v(2)*65536+v(3)
      s.constant=this.v8||!!(v(1)>>>31);s.max=this.v8?s.view.getFloat64(off+16,true):bm(N,s.df,avg,v(4),v(5))
      check(s.lo>=start&&s.hi>=s.lo&&s.max>0)
     }else{s.lo=0;s.hi=Number.MAX_SAFE_INTEGER-1;s.max=Infinity;s.constant=false}
    }
    if(s.lo!==Infinity)end=Math.min(end,s.hi)
   }
   if(end===Infinity)break
   let scoreMax=0,exact=true
   for(let s of streams)if(s.lo<=end){scoreMax+=s.max;exact=exact&&s.constant}
   let limit=top.length===k?top.at(-1).score:-1
   // Later IDs lose equal scores. Nonuniform extremes get outward rounding slack.
   if(!this.exhaustive&&(exact?scoreMax<limit||scoreMax===limit&&start>top[k-1].id:scoreMax*(1+1e-12)<limit)){
    this.skips++
    for(let s of streams)if(s.hi===end&&s.lo!==Infinity)s.i=s.stop
   }else{
    // A document with only nonessential terms cannot beat the threshold.
    // Sum in query order, including for subset tests.
    let active=streams.filter(s=>s.lo<=end),optional=new Set
    if(!this.exhaustive&&this.v8&&limit>0&&active.length>1){
     for(let term of [...active].sort((a,b)=>a.max-b.max)){
      let sum=0;for(let s of active)if(optional.has(s)||s===term)sum+=s.max
      if(sum>limit||sum===limit&&start<=top[k-1].id)break
      optional.add(term)
     }
    }
    const essential=active.filter(s=>!optional.has(s))
    for(let s of essential){
      if(!s.values){
       let count=s.stop-s.i,rows=s.rows||(s.rows=new Float64Array(512))
       for(let i=s.i;i<s.stop;){
        let pos=s.o+i*s.w,page=s.p+Math.floor(pos/16352),off=pos%16352
        if(s.dp!==page){
         s.data=await this.window(page,4,s.i===0&&s.m?page:s.last);s.dp=page
        }
        let take=Math.min(s.stop-i,Math.floor((s.data.length-off)/s.w));check(take>0)
        new Uint8Array(rows.buffer).set(s.data.subarray(off,off+take*s.w),(i-s.i)*s.w);i+=take
       }
       this.buf.set(new Uint8Array(rows.buffer,0,count*s.w),100);check(!this.e.batch(count,s.w,N,s.df,avg))
       new Uint8Array(rows.buffer,0,count*16).set(this.buf.subarray(100,100+count*16))
       if(this.exhaustive&&this.v8&&s.m){
        let peak=0;for(let i=1;i<count*2;i+=2)peak=Math.max(peak,rows[i])
        check(peak===s.max)
       }
       s.values=rows;s.j=0;s.len=count*2;this.scored+=count
      }
      while(s.j<s.len&&s.values[s.j]<start)s.j+=2
    }
    while(true){
     let id=Infinity,sum=0
     for(let s of essential)if(s.j<s.len)id=Math.min(id,s.values[s.j])
     if(id>end)break
     for(let s of essential){
      s.part=0
      if(s.j<s.len&&s.values[s.j]===id){s.part=s.values[s.j+1];s.j+=2}
     }
     if(optional.size){
      let bound=0
      for(let s of active)bound+=optional.has(s)?(id>=s.lo?s.max:0):s.part
      if(bound<top[k-1].score||bound===top[k-1].score&&id>=top[k-1].id){this.rejected++;continue}
      for(let s of optional)s.part=await this.point(s,id)
     }
     for(let s of active)sum+=s.part
     if(top.length<k||sum>=top.at(-1).score)consider({page:Math.floor(id/65536),j:id%65536,id},sum)
    }
    for(let s of streams)if(s.hi===end&&s.lo!==Infinity)s.i=s.stop
   }
   start=end+1
  }
 }
 async hydrate(top){
  // Group repeated pages, then limit outstanding file reads to eight.
  const groups=new Map()
  for(const hit of top){
   if(!groups.has(hit.page))groups.set(hit.page,[])
   groups.get(hit.page).push(hit)
  }
  const jobs=[]
  for(const p of [...groups.keys()].sort((a,b)=>a-b)){
   check(Number.isInteger(p)&&p>0&&p<this.r.pages)
   let job=jobs.at(-1)
   if(!job||this.cache.has('1/'+p)||this.cache.has('1/'+job[0])||p-job[0]>=16||p-job.at(-1)>(this.file?1:3)||this.noMerge)jobs.push([p])
   else job.push(p)
  }
  for(let i=0;i<jobs.length;i+=8){
   await Promise.all(jobs.slice(i,i+8).map(async pages=>{
    let bytes
    if(pages.length>1){
     bytes=await this.read(28+pages[0]*16384,(pages.at(-1)-pages[0]+1)*16384)
     this.merged+=pages.length-1
    }
    for(const p of pages){
     if(bytes){
      const off=(p-pages[0])*16384
      this.buf.set(bytes.subarray(off,off+16384),96)
      const n=this.e.open_page(p,1);check(n>=0)
      const rows=parseExact(td.decode(this.buf.subarray(100,100+n)))
      if(this.cache.size>=this.cap)this.cache.delete(this.cache.keys().next().value)
      this.cache.set('1/'+p,rows)
     }
     for(let hit of groups.get(p))hit.doc=await this.doc(p,hit.j)
    }
   }))
  }
  return top
 }
 async search(q,k=10,hydrate=true){
  let terms=[...new Set(q.normalize('NFKC').toLowerCase().match(/[\p{L}\p{N}]+/gu)||[])];
  if(terms.length>12)throw Error('Use at most 12 terms');
  check(Number.isInteger(k)&&k>=1&&k<=100);
  const cacheKey=JSON.stringify([terms,k]),cached=this.ranks.get(cacheKey);
  if(cached){
   this.ranks.delete(cacheKey);this.ranks.set(cacheKey,cached);
   let list=cached.map(h=>({...h}));return hydrate?this.hydrate(list):list
  }
  let streams=[],top=[];
  function consider(hit,score){
   let lo=0,hi=top.length
   while(lo<hi){
    let mid=(lo+hi)>>>1,t=top[mid]
    if(t.score>score||t.score===score&&t.id<hit.id)lo=mid+1
    else hi=mid
   }
   if(lo<k&&top[lo]?.id!==hit.id){if(top.length===k)top.pop();top.splice(lo,0,{...hit,score})}
  }
  if(this.v7)await this.ranked(terms,k,top,consider);else if(terms.length===1){
   const ref=await this.lookup('t'+terms[0])
   if(ref){
    let [p,off,df]=ref,left=df
    while(left){
     let b=await this.window(p,4,p+Math.floor((off+left*16-1)/16352)),count=Math.min(left,(b.length-off)/16)
     p++;check(count>0&&Number.isInteger(count));this.buf.set(b,100)
     check(!this.e.score_records(b.length,off,count,this.r.n,df,this.r.avg))
     let dv=new DataView(this.buf.buffer,this.buf.byteOffset+100+off,count*16)
     for(let i=0;i<count*16;i+=16){
      const score=dv.getFloat64(i+8,true)
      if(top.length>=k&&score<=top.at(-1).score)continue
      let page=dv.getUint32(i,true),j=dv.getUint32(i+4,true)
      consider({page,j,id:page*65536+j},score)
     }
     off=0;left-=count
    }
   }
  }else{
   async function refill(s){
    s.dv=(await s.it.next()).value;s.pos=0
    s.id=s.dv?s.dv.getUint32(0,true)*65536+s.dv.getUint32(4,true):Infinity
   }
   for(let t of terms){
    let ref=await this.lookup('t'+t)
    if(ref){let stream={it:this.spans(ref)};await refill(stream);streams.push(stream)}
   }
   for(;;){
    let id=Infinity,score=0;
    for(let s of streams)if(s.id<id)id=s.id;
    if(id===Infinity)break;
    for(let s of streams)if(s.id===id){
     score+=s.dv.getFloat64(s.pos+8,true);s.pos+=16
     if(s.pos===s.dv.byteLength)await refill(s)
     else s.id=s.dv.getUint32(s.pos,true)*65536+s.dv.getUint32(s.pos+4,true)
    }
    if(top.length<k||score>top.at(-1).score)consider({page:Math.floor(id/65536),j:id%65536,id},score)
   }
  }
  if(cacheKey.length<=512){
   if(this.ranks.size>=32)this.ranks.delete(this.ranks.keys().next().value)
   this.ranks.set(cacheKey,top.map(h=>({...h})))
  }
  return hydrate?this.hydrate(top):top
 }
}
