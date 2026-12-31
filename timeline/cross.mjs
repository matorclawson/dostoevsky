import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const [archive,keyFile,writer]=process.argv.slice(2)
const b=new Blob([fs.readFileSync(archive)]),key=fs.readFileSync(keyFile,'utf8').trim()
async function open(file,exhaustive=false){
 const Reader=vm.runInNewContext(fs.readFileSync('fleet/'+file+'.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive',{WebAssembly,TextDecoder,TextEncoder,AbortController,atob})
 const v=new Reader(b);await v.unlock(key);v.exhaustive=exhaustive;return v
}
const reference=await open('592b',true)
for(const name of ['592b','candidate']){
 const v=await open(name)
 for(const q of ['alpha zulu','alpha rare','zulu rare','zulu zebra','zulu zebra rare','noexist','commit'])for(const k of [1,10,100]){
  const result=await v.search(q,k),expected=await reference.search(q,k)
  assert.deepEqual(JSON.parse(JSON.stringify(result)),JSON.parse(JSON.stringify(expected)))
  assert.equal(new Set(result.map(x=>x.id)).size,result.length)
 }
 console.log([writer,name,21,'PASS'].join(','))
}
