import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
Object.defineProperty(globalThis,'crypto',{value:undefined,configurable:true})
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive');
const b=new Blob([fs.readFileSync(process.argv[2])]),key=fs.readFileSync(process.argv[3],'utf8').trim()
const shape=process.argv[4],v=new Reader(b,shape==='outside'?128:3),a=new Reader(b)
a.exhaustive=true;await a.unlock(key);const root=await v.unlock(key)
assert.equal(root.schema,'zeo.timeline/v9')
const queries=['alpha','alpha beta','gamma alpha beta','beta gamma alpha','rare alpha','z13 alpha z2','z2 z3 z4 z5 z6 z7 z8 z9 z10 z11 z12 z13','alpha alpha','wide gamma','delta alpha','nothing','z13 z2','z13 gamma','z2 alpha','ae af z13','alpha z13','z13 zz']
for(let q of queries)for(let k of [1,10,100]){
 a.ranks.clear();v.ranks.clear()
 for(let r of [a,v])r.filtered=r.virtual=r.probeRuns=r.ta=r.seeded=r.crossReads=r.scored=r.rejected=r.probes=r.certified=0
 const fast=await v.search(q,k,false)
 assert(v.crossReads<=32);const full=await a.search(q,k,false)
 assert.deepEqual(fast,full,[shape,q,k].join(' '))
 const hydrated=await v.search(q,k)
 assert.deepEqual(hydrated.map(x=>x.id),full.map(x=>x.id))
 assert(hydrated.every(x=>x.doc));assert.deepEqual(hydrated,await a.search(q,k))
 if(shape==='plateau'&&q==='alpha')assert.equal(v.certified,1)
 console.log([shape,q,k,v.certified,v.scored,v.probes,v.rejected,a.scored,v.ta,v.seeded,v.crossReads,v.filtered,v.virtual,v.probeRuns,'PASS'].join(','))
}
const mock=new Reader(b)
mock.r={n:500,avg:2,pages:8};mock.v8=true;mock.e={};mock.directoryTerm=async()=>[1,0,256,8,2,0]
for(let slot of [1,3]){
 const meta=new Uint8Array(48),d=new DataView(meta.buffer)
 d.setUint32(0,1,true);d.setUint32(8,3,true);d.setUint32(slot*4,65536,true);d.setFloat64(16,1,true)
 mock.window=async()=>meta
 await assert.rejects(()=>mock.ranked(['bad'],1,[],()=>{}),/invalid/)
}
const e=v.e
for(let pg of [131071,131072,4294967295]){
 const d=new DataView(v.buf.buffer,v.buf.byteOffset+100,16)
 for(let j of [65535,65536]){
  for(const [i,x] of [pg,j,1,1].entries())d.setUint32(i*4,x,true)
  assert.equal(e.batch(1,16,10,2,1),j===65535?0:-1)
  if(j===65535)assert.equal(d.getFloat64(0,true),pg*65536+j)
 }
}
v.close();a.close()
