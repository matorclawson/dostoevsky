const $=id=>document.getElementById(id),add=(p,t,s,c)=>{let e=document.createElement(t);if(c)e.className=c;e.textContent=s;p.append(e);return e},
btn=(p,s,fn,c)=>{let b=add(p,'button',s,c);b.onclick=()=>work(fn);return b},
date=t=>new Date(t*1000).toISOString(),month=t=>{let d=new Date(t*1000);return d.getUTCFullYear()*12+d.getUTCMonth()},
step={'1h':3600,'6h':21600,Day:86400,Week:604800,Month:0,'All-Time':0},
start=(z,i)=>step[z]?i*step[z]-(z==='Week'?259200:0):Date.UTC(Math.floor(i/12),i%12,1)/1000,
num=(z,t)=>step[z]?Math.floor((t+(z==='Week'?259200:0))/step[z]):month(t);
let vault,r,z='Day',end,workBusy=false,selected;
function meter(){$('meter').textContent=vault.reads+' reads · '+vault.hits+' cache hits'}
async function work(fn){
 if(workBusy)return;workBusy=true;$('error').textContent='';
 try{await fn();meter()}catch(e){$('drawer').close();$('error').textContent=e.message}finally{workBusy=false}
}
async function openVault(){
 if($('go').disabled)return;
 $('go').disabled=true;$('msg').textContent='Opening…';
 try{
  let file=selected||$('file').files[0];if(!file&&!location.protocol.startsWith('http'))throw Error('Select a .dost file first.');
  vault=new DostEncryptedArchive(file);let secret=$('secret').value;$('secret').value='';
  r=await vault.unlock(secret,$('mode').selectedIndex===1);secret='';end=r.hi;
  $('stats').replaceChildren();$('filter').length=1;
  for(let [k,v] of Object.entries({Projects:r.lanes.length,Commits:r.counts.commit,Sessions:r.counts.session,Decisions:r.counts.card,Papers:r.counts.paper,Proofs:r.counts.proof})){
   let box=add($('stats'),'div','');add(box,'b',(v||0).toLocaleString('en-GB'));add(box,'small',k)
  }
  for(let g of new Set(r.lanes.map(l=>l[1])))$('filter').add(new Option(g,g));
  await draw();$('gate').hidden=true;$('app').hidden=$('lock').hidden=false;meter()
 }catch(e){vault?.close();$('msg').textContent=e.message}finally{$('go').disabled=false}
}
async function draw(){
 let zoom=z==='All-Time'?'Month':z,hi=num(zoom,end),low=num(zoom,r.lo),span=z==='All-Time'?Math.max(1,Math.ceil((hi-low+1)/24)):1;
 let first=z==='All-Time'?low:hi-({'1h':24,'6h':24,Day:14,Week:8,Month:12}[z]-1);
 let ranges=[];
 for(let i=first;i<=hi;i+=span)ranges.push([start(zoom,i),start(zoom,Math.min(i+span,hi+1))]);
 $('range').textContent=date(ranges[0][0]).slice(0,10)+' – '+date(Math.min(r.hi,ranges.at(-1)[1]-1)).slice(0,10)+' UTC';
 $('prev').disabled=first<=low;$('next').disabled=hi>=num(zoom,r.hi);
 $('zooms').replaceChildren();
 for(let k of Object.keys(step))btn($('zooms'),k,()=>{z=k;end=r.hi;return draw()},k===z?'active':'');
 let bins=r.lanes.map(()=>ranges.map(()=>[0,0,0,0]));
 for(let tile=Math.floor(first/24);tile<=Math.floor(hi/24);tile++){
  let b=await vault.lookup('z'+zoom+'/'+tile);if(!b)continue;
  for(let p=b[0];p<b[1];p++)for(let [i,m] of await vault.page(p,3))for(let [k,v] of Object.entries(m)){
   let cell=bins[i][Math.floor((tile*24+Number(k)-first)/span)];
   if(cell)v.forEach((a,j)=>cell[j]+=a)
  }
 }
 let table=$('heat');table.replaceChildren();let head=add(table,'tr','');add(head,'th','PROJECT');
 for(let [a] of ranges)add(head,'th',zoom==='Month'?date(a).slice(0,7):zoom==='1h'?date(a).slice(11,16):date(a).slice(5,10)+(zoom==='6h'?' '+date(a).slice(11,13):''));
 r.lanes.forEach(([slug,group],i)=>{
  if($('filter').value&&group!==$('filter').value)return;
  let tr=add(table,'tr','');btn(add(tr,'td','','lane'),slug,()=>browse(i,r.lo,r.hi+1,false));
  bins[i].forEach(([n,m,s,d],j)=>{
   let [a,b]=ranges[j];let v=btn(add(tr,'td',''),n||((s+d)?'•':''),()=>browse(i,a,b,true),'cell a'+(n>30?4:n>12?3:n>3?2:n?1:0)+(s+d?' dot':''));
   v.title=slug+' · '+date(a)+' · '+n+' commits, '+m+' merges, '+s+' sessions, '+d+' decisions or proofs';v.setAttribute('aria-label',v.title)
  })
 })
}
function panel(t){clearImages();$('content').replaceChildren();$('title').textContent=t;if(!$('drawer').open)$('drawer').showModal();$('drawer').scrollTop=0}
function show([lane,t,k,d],score){
 let e=add($('content'),'article','','entry');
 add(e,'small',[k.toUpperCase(),r.lanes[lane]?.[0],t?date(t).slice(0,16).replace('T',' ')+' UTC':'',score?'BM25 '+score.toFixed(2):''].filter(Boolean).join(' · '));
 add(e,'h3',d.subject||d.title||d.path||d.summary||k);
 if(k==='commit')add(e,'p',d.sha+' · '+d.author+(d.merge?' · merge':''));
 if(k==="session"){add(e,"p",[d.session_id,d.seat,d.trigger,d.handover_path].filter(Boolean).join(" · "));add(e,"pre",d.body||d.handover_body||d.text||"Metadata only · no embedded handover body")}
 if(k==='paper')markdown(e,d.body);if(k==='proof'){add(e,'p',[d.status,d.seat,d.staged_at,d.staged_at_source].filter(Boolean).join(' · '));add(e,'p',d.summary);for(let a of d.artifacts||[])artifact(e,a.file,a.label)}
 if(k==='card'){
  add(e,'p',d.status+' · '+d.hex6+' · '+d.summary);
  if(d.ruling)add(e,'p',d.ruling);if(k==='card'&&!d.decided&&!['closed','decided'].includes(d.status?.toLowerCase()))for(let g of d.question_groups||[])for(let o of g.options||[]){
   add(e,'p',o.code+' · '+o.text);
   btn(e,'Copy reply '+o.code,async()=>{await navigator.clipboard.writeText(d.hex6+' '+o.code)})
  }
  for(let a of d.sources||[])artifact(e,a.href,a.label,a.kind==='image')
 }
}
async function browse(i,a,b,zoom){
 panel(r.lanes[i][0]);add($('content'),'small',date(a)+' — '+date(b)+' (exclusive)');
 if(zoom&&z!=='1h')btn($('content'),'Zoom in',async()=>{z=Object.keys(step)[Object.keys(step).indexOf(z)-1];end=Math.min(b-1,r.hi);$('drawer').close();await draw()});
 let it=vault.events(i,a,b);
 async function more(){
  for(let k=0;k<30;k++){let v=await it.next();if(v.done){if(!k)add($('content'),'p','No more events');return}show(v.value)}
  let m=btn($('content'),'Load more',()=>{m.remove();return more()})
 }await more()
}
$('go').onclick=openVault;$('secret').onkeydown=e=>{if(e.key==='Enter')openVault()};
$('mode').onchange=()=>{$('secret').placeholder=$('mode').selectedIndex?'Enter passphrase':'Paste the key';$('secret').value=''};
$('lock').onclick=()=>{vault?.close();location.reload()};
$('file').onchange=()=>{selected=$('file').files[0];$('msg').textContent=selected?.name||''};
$('gate').ondragover=e=>e.preventDefault();$('gate').ondrop=e=>{e.preventDefault();selected=e.dataTransfer.files[0];$('msg').textContent=selected?.name||''};
$('close').onclick=()=>$('drawer').close();
$('find').onclick=()=>work(async()=>{let hits=await vault.search($('q').value);panel(hits.length?'Top matches':'No matches');for(let h of hits)show(h.doc,h.score)});
$('q').onkeydown=e=>{if(e.key==='Enter')$('find').click()};
$('filter').onchange=()=>work(draw);
$('now').onclick=()=>work(()=>{end=r.hi;return draw()});
for(let [id,dir] of [['prev',-1],['next',1]])$(id).onclick=()=>work(()=>{end=Math.min(r.hi,start(z,num(z,end)+dir*({'1h':24,'6h':24,Day:14,Week:8,Month:12}[z])+1)-1);return draw()});
if(location.protocol.startsWith('http'))$('hint').textContent='Use the adjacent archive or select a local .dost file.';
let frag=new URLSearchParams(location.hash.slice(1)).get('key');
if(frag){
 try{history.replaceState(null,'',location.href.split('#')[0]);$('secret').value=frag;if(location.protocol.startsWith('http'))openVault();else $('file').addEventListener('change',openVault,{once:true})}catch{$('msg').textContent='Could not clear fragment. Open without a fragment.'}
 frag=null
}
let images=[];
function clearImages(){for(let u of images)URL.revokeObjectURL(u);images=[]}
$('drawer').onclose=clearImages;
function markdown(el,text){
 let code=false,lines=[];
 function flush(){if(lines.length)add(el,code?'pre':'p',lines.join('\n'));lines=[]}
 for(let line of text.split('\n')){
  if(line.startsWith('```')){flush();code=!code;continue}
  if(!code&&/^#{1,6} /.test(line)){flush();add(el,'h3',line.replace(/^#+ /,''))}
  else if(!code&&!line.trim())flush();else lines.push(line)
 }flush()
}
function artifact(el,path,label,img=false){
 let button=btn(el,(img?'View ':'Read ')+(label||path),async()=>{
  let ref=await vault.lookup((img?'i':'p')+path)
  if(!ref){button.textContent='Unavailable in this snapshot · '+path;button.disabled=true;return}
  if(!img){let item=await vault.doc(...ref);panel('Document');show(item);return}
  let chunks=[];check(ref[1]<=513)
  for(let i=0;i<ref[1];i++)chunks.push(await vault.page(ref[0]+i,5))
  let type=({137:'image/png',255:'image/jpeg',82:'image/webp'})[chunks[0][0]];check(type);
  let u=URL.createObjectURL(new Blob(chunks,{type}));images.push(u);
  let im=add(el,'img','');im.alt=label||path;im.src=u;button.disabled=true
 })
}
for(let [id,prefix,kind,title] of [['cards','c','card','Decisions'],['proofs','f','proof','Proof packets']]){
 $(id).onclick=()=>work(async()=>{
  panel(title);let n=r.counts[kind]||0,i=0
  if(!n)add($('content'),'p','No entries in this snapshot')
  async function more(){
   for(let end=Math.min(i+10,n);i<end;i++){
    let loc=prefix==='c'&&r.cards?r.cards[i].slice(1):await vault.lookup(prefix+String(i).padStart(10,'0'));check(loc)
    let row=await vault.doc(...loc);check(row[2]===kind);show(row)
   }
   if(i<n){let b=btn($('content'),'Load more',()=>{b.remove();return more()})}
  }await more()
 })
}
if(window.showOpenFilePicker&&window.indexedDB){
 $('persist').hidden=false;let handle;
 async function storeHandle(op,h){
  let db=await new Promise((resolve,reject)=>{let req=indexedDB.open('zeo-file',1);req.onupgradeneeded=()=>req.result.createObjectStore('files');req.onsuccess=()=>resolve(req.result);req.onerror=()=>reject(req.error)})
  try{return await new Promise((resolve,reject)=>{let tx=db.transaction('files','readwrite'),s=tx.objectStore('files'),req=op==='save'?s.put(h,1):op==='forget'?s.delete(1):s.get(1);tx.oncomplete=()=>resolve(req.result);tx.onabort=()=>reject(tx.error)})}finally{db.close()}
 }
 function action(fn){return async()=>{try{await fn()}catch{$('msg').textContent='File permission unavailable. Select the snapshot manually.'}}}
 $('reuse').disabled=true;
 storeHandle('load').then(h=>{if(h){handle=h;$('reuse').disabled=false}}).catch(()=>{});
 $('remember').onclick=action(async()=>{let [h]=await showOpenFilePicker();selected=await h.getFile();await storeHandle('save',h);handle=h;$('reuse').disabled=false;$('msg').textContent=selected.name});
 $('reuse').onclick=action(async()=>{check(await handle.requestPermission({mode:'read'})==='granted');selected=await handle.getFile();$('msg').textContent=selected.name});
 $('forget').onclick=action(async()=>{await storeHandle('forget');selected=handle=null;$('file').value='';$('reuse').disabled=true;$('msg').textContent='File reference removed'})
}
