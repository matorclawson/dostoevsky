// Node-level negative control: a wrong key and an altered ciphertext page are refused. Not browser evidence.
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import vm from 'node:vm'
import assert from 'node:assert/strict'
import {execFileSync} from 'node:child_process'
import {randomBytes} from 'node:crypto'
const Reader=vm.runInThisContext(fs.readFileSync('ZEO-Progress-Timeline-LIVE.html','utf8').split('<script>')[1].split('const $=')[0]+'\nDostEncryptedArchive')
const d=fs.mkdtempSync(path.join(os.tmpdir(),'reject-'))
try{
 const key=randomBytes(32).toString('hex'),keyFile=path.join(d,'key'),src=path.join(d,'in'),out=path.join(d,'out')
 fs.writeFileSync(keyFile,key,{mode:0o600})
 fs.writeFileSync(src,JSON.stringify({now_ts:1800000000,lanes:[{slug:'a',group:'G',commits:[],sessions:[]}],proof_packets:[{schema:'zeo.proof-packet/v1',project:'demo/task',task_id:'case',status:'HELD',staged_at:'2026-12-30T00:00:00Z',summary:'needle'}]}))
 // Set DOST_SEAL to exercise a specific native writer; otherwise test pack.py.
 const writer=process.env.DOST_SEAL
 if(writer) execFileSync(writer,['pack',src,out,'--key-file',keyFile])
 else execFileSync('python3',['-IB','pack.py',src,out,'--key-file',keyFile])
 const good=fs.readFileSync(out),H=28,P=16384
 const open=(bytes,k=key)=>{const v=new Reader(new Blob([bytes]));return v.unlock(k).then(r=>[v,r])}
 const readAll=async bytes=>{const [v,r]=await open(bytes);for await(const row of v.events(1,r.lo,r.hi+1))void row;await v.search('needle');v.close()}
 await readAll(good)
 await assert.rejects(open(good,randomBytes(32).toString('hex')),/Unlock failed or archive invalid/)
 const pages=(good.length-H)/P
 assert(Number.isInteger(pages)&&pages>1)
 // Every page opens under exactly one section; one flipped bit (body or tag) must then refuse it.
 for(let i=0;i<pages;i++){
  const found=[]
  for(let s=0;s<6;s++){const [v]=await open(good);try{if(i){await v.page(i,s)}found.push(s)}catch{}v.close();if(!i)break}
  assert.equal(found.length,1,`page ${i} sections ${found}`)
  for(const at of [H+i*P,H+i*P+P-1]){
   const bad=Buffer.from(good);bad[at]^=1
   await assert.rejects(async()=>{const [v]=await open(bad);try{await v.page(i,found[0])}finally{v.close()}},/Unlock failed or archive invalid/,`offset ${at}`)
  }
 }
 const salted=Buffer.from(good);salted[12]^=1
 await assert.rejects(open(salted))
 await assert.rejects(open(good.subarray(0,good.length-1)))
 await readAll(good)
 console.log(`PASS wrong key, salt, truncation, and body and tag bits of all ${pages} pages`)
}finally{fs.rmSync(d,{recursive:true,force:true})}
