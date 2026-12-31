from pathlib import Path as P
from base64 import b64encode as b
from hashlib import sha256
js=P('reader.js').read_text().replace('WASM_BASE64',b(P('reader.wasm').read_bytes()).decode())+'\n'+P('ui.js').read_text()
P('ZEO-Progress-Timeline-LIVE.html').write_text(P('timeline.html').read_text().replace('APP_JS',js).replace('SCRIPT_HASH',b(sha256(js.encode()).digest()).decode()))
