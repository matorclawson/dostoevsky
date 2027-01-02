// Print every published proof record of an archive as JSON.
import fs from 'node:fs'
import vm from 'node:vm'
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive')
const v=new Reader(new Blob([fs.readFileSync(process.argv[2])]))
const r=await v.unlock(fs.readFileSync(process.argv[3],'utf8').trim())
const out=[]
for (let i=0;i<r.lanes.length;i++)
  for await (const row of v.events(i,r.lo,r.hi+1))
    if (row[3]?.task_id!==undefined) out.push({lane:r.lanes[i][0],record:row[3]})
if (out.length!==r.counts.proof) throw new Error(`read ${out.length} of ${r.counts.proof} proofs`)
console.log(JSON.stringify(out))
v.close()
