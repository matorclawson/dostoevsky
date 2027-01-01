// parseExact on this engine and on one whose JSON.parse gives no source text.
import fs from 'node:fs'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const src=fs.readFileSync('reader.js','utf8'),code=src.slice(src.indexOf('const parseExact='),src.indexOf('class DostEncryptedArchive'))+'\nparseExact'
const load=json=>vm.runInNewContext(code,{JSON:json,Error,Number,BigInt})
const real=JSON,old={parse:(t,f)=>real.parse(t,f&&((k,v)=>f(k,v)))}
const safe='{"id":"1234567890123456","weight":0.5,"n":9007199254740991}'
let hasSource=false
real.parse('1',(_k,_v,c)=>{hasSource=typeof c?.source==='string'})
if(hasSource)assert.equal(load(real)('{"n":9007199254740993}').n,9007199254740993n)
else assert.throws(()=>load(real)('{"n":9007199254740993}'),/cannot read large integers/)
for(const json of [real,old])assert.equal(real.stringify(load(json)(safe)),safe)
assert.throws(()=>load(old)('{"n":9007199254740993}'),/cannot read large integers/)
// A large float is not a large integer, with or without a long digit string beside it.
for(const json of [real,old])for(const text of ['{"weight":1e20}','{"id":"1234567890123456","weight":1e20}','{"id":"a\\"9007199254740993","weight":1e+20}'])assert.equal(load(json)(text).weight,1e20)
assert.throws(()=>load(old)('{"weight":1e20,"n":-9007199254740993}'),/cannot read large integers/)
console.log('PASS parseExact')
