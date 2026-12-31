"""Compare normal and commit-line inputs on the same generated lane."""
from pathlib import Path
import csv,sys,subprocess,tempfile,json,time,resource
from cryptography.hazmat.primitives.ciphers.aead import AESGCMSIV
import hmac,struct
def clear(path,key):
 with path.open('rb') as f:
  header=f.read(28)
  aes=AESGCMSIV(hmac.digest(hmac.digest(header[12:],bytes.fromhex(key.read_text().strip()),'sha256'),b'zeo.timeline/v5/page\1', 'sha256'))
  ctx=bytes(32)
  for i in range((path.stat().st_size-28)//16384):
   block=f.read(16384)
   for t in range(6):
    nonce=struct.pack('<III',t,i,0)
    try:raw=aes.decrypt(nonce,block,header+nonce+ctx)
    except Exception:continue
    break
   else:raise AssertionError(i)
   if not i:
    r=json.loads(raw[4:4+int.from_bytes(raw[:4],'little')]);ctx=bytes.fromhex(r.pop('context'));yield r
   else:yield (t,raw)
