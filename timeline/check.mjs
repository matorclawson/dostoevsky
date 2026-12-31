import fs from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
const [archive,keyfile]=process.argv.slice(2);
const html=fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8'),script=html.split('<script>')[1].split('</script>')[0];
assert(html.includes(crypto.createHash('sha256').update(script).digest('base64')));
const Reader=vm.runInThisContext(script.split('const $=')[0]+'\nDostEncryptedArchive');
const b=fs.readFileSync(archive),file=new Blob([b]),key=fs.readFileSync(keyfile,'utf8').trim();
const v=new Reader(file);let r=await v.unlock(key);
console.log('Root reads',v.reads,'pages',r.pages,'counts',r.counts);
assert.equal(v.reads,2);
for(let bad of ['', '00'.repeat(32), '01'.repeat(32)])await assert.rejects(()=>new Reader(file).unlock(bad));
for(let j of [0,13,44,16411]){
 let m=Buffer.from(b);m[j]^=1;await assert.rejects(()=>new Reader(new Blob([m])).unlock(key))
}
await assert.rejects(()=>new Reader(file.slice(0,-1)).unlock(key));
await assert.rejects(()=>v.page(1,9));
let m=Buffer.from(b);m.set(b.subarray(28+2*16384,28+3*16384),28+16384);
let alt=new Reader(new Blob([m]));await alt.unlock(key);await assert.rejects(()=>alt.page(1,1));
let seen={};
for(let i=0;i<r.lanes.length;i++){
 for await(let [,t,k] of v.events(i,r.lo,r.hi+1))seen[k]=(seen[k]||0)+1
}
for(let k of ['commit','session','card','proof'])assert.equal(seen[k]||0,(r.counts[k]||0)+(k==='card'?r.counts.card_ref||0:0));
console.log('Event traversal PASS',seen);
for(let q of ['requisite variety','a7c4e2','dostoevsky','handover','release','81fc31e7c','zzabsent4986a571df85']){
 const reads=v.reads,hits=await v.search(q);
 console.log(q,hits.length,v.reads-reads);
 if(process.env.ORACLE){
 const expected=JSON.parse(fs.readFileSync(process.env.ORACLE))[q];
 assert.equal(hits.length,expected.length);
 hits.forEach((h,i)=>{assert.equal(h.id,expected[i][0]);assert(Math.abs(h.score-expected[i][1])<1e-8)})
 }
}
console.log('PASS integrity, event counts and search')
