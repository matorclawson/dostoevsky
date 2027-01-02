import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive')
const v=new Reader(new Blob([fs.readFileSync(process.argv[2])]))
const r=await v.unlock(fs.readFileSync(process.argv[3],'utf8').trim())
const [ints,float,text]=(await v.events(1,r.lo,r.hi+1).next()).value[3].extra.nested
assert.deepEqual(ints.map(String),JSON.parse(process.argv[4]))
assert.equal(typeof ints[0],'number')
assert.equal(typeof ints[1],'bigint')
if (process.argv[5] === 'zeros') {
  assert.equal(float.length, 5)
  assert.equal(float[0], 0)
  assert.ok(Object.is(float[1], -0))
  assert.equal(float[2], 0)
  assert.equal(float[3], Number.MIN_VALUE)
  assert.equal(float[4], 0.125)
} else if (process.argv[5] === 'decimals') {
  assert.deepEqual(float, [0.1, 9007199254740992, -9007199254740992, 1.0, 1.0000000000000004, 2.2250738585072014e-308, Number.MAX_VALUE])
} else {
  assert.equal(float,0.125)
}
assert.equal(text,'9007199254740993')
v.close()
