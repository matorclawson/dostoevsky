import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive')
const v=new Reader(new Blob([fs.readFileSync(process.argv[2])]))
const r=await v.unlock(fs.readFileSync(process.argv[3],'utf8').trim())
assert.equal(r.counts.proof,1)
assert.equal(r.lanes[1][0],'demo')
const row=(await v.events(1,r.lo,r.hi+1).next()).value
assert.equal(row[3].schema,'zeo.proof-packet/v1')
assert.equal(!!row[3].schema_inferred,process.argv[4]!=='explicit')
assert.equal((await v.search('needlelegacy')).length,1)
v.close()
