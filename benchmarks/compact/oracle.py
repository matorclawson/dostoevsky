"""Independent offline oracle. Reconstruct bytes from earlier textual deliveries."""
def verify(hit,compact,history):
    if any(hit[k]!=compact.get(k) for k in ('id','version','byte_start','byte_end')):
        raise ValueError('ambiguous reference')
    key=(hit['id'],hit['version'])
    start,end=hit['byte_start'],hit['byte_end']
    b=hit.get('text','').encode()
    if start<0 or end-start!=len(b):raise ValueError('invalid span')
    chunks=history.setdefault(key,[])
    if compact.get('seen'):
        got=bytearray(len(b));mask=bytearray(len(b))
        for base,data in chunks:
            a,z=max(start,base),min(end,base+len(data))
            if z>a:
                got[a-start:z-start]=data[a-base:z-base]
                mask[a-start:z-start]=bytes([1])*(z-a)
        if not b or not all(mask) or got!=b:raise ValueError('missing or inconsistent evidence')
    else:
        if compact.get('text','')!=hit.get('text',''):raise ValueError('text changed')
        chunks.append((start,b))
