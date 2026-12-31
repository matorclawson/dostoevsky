import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
Object.defineProperty(globalThis,'crypto',{value:undefined,configurable:true})
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive');
const b=new Blob([fs.readFileSync(process.argv[2])]),key=fs.readFileSync(process.argv[3],'utf8').trim()
let v=new Reader(b),a=new Reader(b);a.exhaustive=true;await a.unlock(key);let r=await v.unlock(key);
assert.equal(r.counts.card,1);assert.equal(r.counts.card_ref,1)
for(let i of [0,1]){let it=v.events(i,r.lo,r.hi+1),doc=(await it.next()).value;assert.equal(doc[0],i);assert.equal(doc[2],'card');assert.equal(doc[3].hex6,'abc123')}
for(let q of ['sharedmarker','x'.repeat(20000),'𐐨','aaa','한글','豈','ꜣ','𠀀','龥','wide'])assert.equal((await v.search(q)).length,1,q.slice(0,22))
let seed=1234;function rand(){return (seed=seed*16807%2147483647)}
for(let i=0;i<120;i++){
 const q=Array.from({length:1+rand()%7},()=>['alpha','common',...Array.from({length:10},(_,j)=>'s'+j)][rand()%12]).join(' '),k=[1,3,10,50,100][i%5];
 v.ranks.clear();a.ranks.clear()
 const slim=l=>l.map(h=>[h.id,h.score]);assert.deepEqual(slim(await v.search(q,k)),slim(await a.search(q,k)),q)
}
assert(v.skips>0);console.log('PASS exhaustive parity 120, skip intervals',v.skips,'scored',v.scored,'exhaustive',a.scored)
