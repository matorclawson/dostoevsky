// parseExact on this engine and on one whose JSON.parse gives no source text.
import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const src=fs.readFileSync('reader.js','utf8'),code=src.slice(src.indexOf('const parseExact='),src.indexOf('class DostEncryptedArchive'))+'\nparseExact'
const load=json=>vm.runInNewContext(code,{JSON:json,Error,Number,BigInt})
const real=JSON,old={parse:(t,f)=>real.parse(t,f&&((k,v)=>f(k,v)))}
const safe='{"id":"1234567890123456","weight":0.5,"n":9007199254740991}'
assert.equal(load(real)('{"n":9007199254740993}').n,9007199254740993n)
for(const json of [real,old])assert.equal(real.stringify(load(json)(safe)),safe)
assert.throws(()=>load(old)('{"n":9007199254740993}'),/cannot read large integers/)
console.log('PASS parseExact')
