"""Proof inputs must not silently overwrite duplicate JSON object members."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

proof = '{"schema":"zeo.proof-packet/v1","project":"demo/task","task_id":"case","staged_at":"2026-12-30T00:00:00Z",%s}'
cases = {
    'same': '"status":"first","status":"second"',
    'escaped': '"status":"first","\\u0073tatus":"second"',
    'nested': '"extra":{"source":"first","source":"second"}',
    'inside_array': '"extra":[{"x":1,"x":2}]',
}
with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp); key=root/'key'; key.write_text(os.urandom(32).hex()); key.chmod(0o600)
    doc='{"now_ts":1800000000,"lanes":[{"slug":"demo","group":"G","commits":[],"sessions":[]}],"proof_packets":[%s]}'
    writers=[('native',[os.environ.get('DOST_SEAL','./dost-seal'),'pack']),('python',[sys.executable,'-IB','pack.py'])]
    for name,cmd in writers:
        for case,content in cases.items():
            for form in ('raw','embedded','external'):
                p=proof % content
                src=root/f'{name}-{case}-{form}.in'; ext=root/f'{name}-{case}-{form}.json'
                if form=='external':
                    src.write_text(doc % '');ext.write_text(p); args=['--proof',ext]
                else:
                    src.write_text((doc % p) if form=='raw' else '<script>const DATA = '+(doc % p)+';</script>');args=[]
                out=root/f'{name}-{case}-{form}.dost'
                result=subprocess.run(cmd+[src,out,'--key-file',key,*args],capture_output=True,text=True)
                assert result.returncode!=0 and not out.exists(),(name,case,form)
                assert 'input.duplicate-key' in result.stderr and str(ext if form=='external' else src) in result.stderr,(name,case,form,result.stderr)
                assert 'first' not in result.stderr and 'second' not in result.stderr,(name,case,form)
        # Keys may repeat in different objects, and colons inside strings are not object keys.
        src=root/f'{name}-valid.in';out=root/f'{name}-valid.dost'
        src.write_text(doc % (proof % '"extra":{"one":{"k":"a:b [] {} \\\" quoted"},"two":{"k":"v"}}'))
        subprocess.run(cmd+[src,out,'--key-file',key],check=True,capture_output=True)
        print(name,'PASS')
