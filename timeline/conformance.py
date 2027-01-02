"""Run one set of proof-ingestion cases against both writers (PROOF-INGESTION.md section 8).

Each case states the draft rule. KNOWN lists where a writer does not meet it today. The run
fails when a result differs from that list, in either direction.
"""
import csv,json,os,subprocess,sys,tempfile
from pathlib import Path as P

def packet(**changes):
    p=dict(schema='zeo.proof-packet/v1',project='demo/task',task_id='case',status='HELD',staged_at='2026-12-30T00:00:00Z')
    p.update(changes)
    return {k:v for k,v in p.items() if v is not ...}

REFUSE=None
def legacy(**c): return packet(schema=...,**c)
def marked(p,**c): return dict(p,**c)

# name: (embedded, raw_input, external, expected published records or REFUSE)
def cases():
    one=packet()
    yield 'explicit',[one],False,[],[one]
    yield 'legacy_embedded',[legacy()],False,[],[marked(legacy(),schema=one['schema'],schema_inferred=True)]
    yield 'legacy_raw',[legacy()],True,[],REFUSE
    yield 'legacy_external',[],False,[legacy()],REFUSE
    yield 'schema_bad_second',[one],False,[packet(schema='bad')],REFUSE
    yield 'legacy_blank_status',[legacy(status=' ')],False,[],REFUSE
    for bad in (None,False,42,[], 'not-a-packet'):
        yield 'entry_'+type(bad).__name__,[bad],False,[],REFUSE
    yield 'entry_raw',[42],True,[],REFUSE
    yield 'entry_external',[],False,[42],REFUSE
    yield 'foreign_schema',[packet(schema='zeo.proof-packet/v2')],False,[],REFUSE
    yield 'null_schema',[packet(schema=None)],False,[],REFUSE
    yield 'blank_task',[packet(task_id=' ')],False,[],REFUSE
    yield 'external_blank_project',[],False,[packet(project=' ')],REFUSE
    yield 'external_bad_lane',[],False,[packet(project=' /task')],REFUSE
    yield 'one_bad_of_two',[one,packet(task_id=' ')],False,[],REFUSE
    yield 'unbound_project',[packet(project='other/task')],False,[],[packet(project='other/task')]
    yield 'unicode_project',[packet(project='évidence/task/subtask')],False,[],[packet(project='évidence/task/subtask')]
    yield 'multibyte_lane_limit',[packet(project='é'*128+'/task')],False,[],[packet(project='é'*128+'/task')]
    yield 'multibyte_lane_over',[packet(project='é'*129+'/task')],False,[],REFUSE
    yield 'case_sensitive_lane',[packet(project='Demo/task')],False,[],[packet(project='Demo/task')]
    yield 'multiple_lanes',[one,packet(project='other/task',task_id='other')],False,[],[one,packet(project='other/task',task_id='other')]
    yield 'blank_lane',[packet(project=' /task')],False,[],REFUSE
    yield 'long_lane',[packet(project='x'*257)],False,[],REFUSE
    yield 'long_existing_lane',[packet(project='x'*257)],False,[],REFUSE
    yield 'control_existing_lane',[packet(project='bad\x01lane')],False,[],REFUSE
    yield 'unknown_field',[packet(extra={'a':[1,'2',None]})],False,[],[packet(extra={'a':[1,'2',None]})]
    for name,at,ok in [
        ('space','2026-12-30 00:00:00Z',False),('basic','20261230T000000Z',False),
        ('year_zero','0000-01-01T00:00:00Z',False),('single_hour','2026-12-30T1:00:00Z',False),
        ('zone_hour_24','2026-12-30T00:00:00+24:00',False),('zone_minute_60','2026-12-30T00:00:00+01:60',False),
        ('year_first','0001-01-02T00:00:00Z',False),('year_last','9999-12-30T00:00:00Z',False),
        ('epoch','1970-01-01T00:00:00Z',True),('pre_epoch','1969-12-31T23:59:59Z',False),
        ('archive_last','5138-11-16T09:46:38Z',True),('archive_last_fraction','5138-11-16T09:46:38.999999999Z',True),('archive_over','5138-11-16T09:46:39Z',False),
        ('epoch_offset','1970-01-01T01:00:00+01:00',True),('pre_epoch_offset','1970-01-01T00:00:00+01:00',False),
        ('zone_max','2026-12-30T00:00:00+23:59',True),('leap_day','2024-02-29T00:00:00Z',True),('invalid_day','2025-02-29T00:00:00Z',False),
        ('offset_no_colon','2026-12-30T00:00:00+0000',False),('no_zone','2026-12-30T00:00:00',False),
        ('lower_t_z','2026-12-30t00:00:00z',False),('second_60','2026-12-30T00:00:60Z',False),
        ('no_seconds','2026-12-30T00:00Z',True),('comma_fraction','2026-12-30T00:00:00,5Z',True),
        ('fraction_without_seconds','2026-12-30T00:00.5Z',False),
        ('empty_fraction','2026-12-30T00:00:00.Z',False),
        ('offset','2026-12-30T01:00:00+01:00',True)]:
        yield 'time_'+name,[packet(staged_at=at)],False,[],[packet(staged_at=at)] if ok else REFUSE
    named=packet(staged_at=...,artifacts=[dict(file='20261230-0000-demo.md')])
    yield 'time_from_artifact',[named],False,[],[marked(named,staged_at='2026-12-30T00:00:00Z',staged_at_source='artifact_filename')]
    yield 'time_underivable',[packet(staged_at=...,artifacts=[])],False,[],REFUSE
    yield 'time_external_bad',[],False,[packet(staged_at='not-a-time',status='PRIVATE-CONTENT-CANARY')],REFUSE
    mixed=packet(staged_at=...,artifacts=[{},dict(file='20261230-0000-demo.md')])
    yield 'time_mixed_artifact',[mixed],False,[],[marked(mixed,staged_at='2026-12-30T00:00:00Z',staged_at_source='artifact_filename')]
    invalid=packet(staged_at=...,artifacts=[dict(file=42),dict(file='20261230-0000-demo.md')])
    yield 'time_nonstring_artifact',[invalid],False,[],[marked(invalid,staged_at='2026-12-30T00:00:00Z',staged_at_source='artifact_filename')]
    yield 'time_no_named_artifact',[packet(staged_at=...,artifacts=[{},dict(file=42)])],False,[],REFUSE
    latest=packet(staged_at=...,artifacts=[dict(file='20261230-0000-a.md'),dict(file='20261231-0001-b.md')])
    yield 'time_newest_artifact',[latest],False,[],[marked(latest,staged_at='2026-12-31T00:01:00Z',staged_at_source='artifact_filename')]
    for value in (None,False,0,[],{}):
        yield 'time_nonstr_'+type(value).__name__,[packet(staged_at=value,artifacts=[dict(file='20261230-0000-demo.md')])],False,[],REFUSE
    yield 'time_empty_derived',[packet(staged_at='',artifacts=[dict(file='20261230-0000-demo.md')])],False,[],[marked(packet(staged_at='2026-12-30T00:00:00Z',artifacts=[dict(file='20261230-0000-demo.md')]),staged_at_source='artifact_filename')]
    old=packet(status='old');new=packet(status='new',staged_at='2026-12-31T00:00:00Z')
    yield 'dup_newer_second',[old,new],False,[],[new]
    yield 'dup_newer_first',[new,old],False,[],[new]
    newest=packet(status='newest',staged_at='2027-01-01T00:00:00Z')
    yield 'dup_chain',[old],False,[new,newest],[newest]
    yield 'dup_late_older',[newest],False,[old,new],[newest]
    yield 'dup_raw_external',[old],True,[new],[new]
    derived=packet(staged_at=...,artifacts=[dict(file='20261230-0000-demo.md')])
    yield 'dup_derived_time',[derived,new],False,[],[new]
    a=packet(status='first');b=packet(status='second')
    yield 'dup_equal_embedded_wins',[a],False,[b],[a]
    offset_equal=packet(status='second',staged_at='2026-12-30T01:00:00+01:00')
    yield 'dup_equal_offset',[a,offset_equal],False,[],[a]
    strange=packet(task_id='case\nforged log',status='first')
    yield 'dup_escaped_task',[strange,dict(strange,status='second')],False,[],[strange]
    offset_new=packet(status='new',staged_at='2026-12-29T20:00:01-04:00')
    yield 'dup_newer_offset',[a,offset_new],False,[],[offset_new]
    n1=packet(status='first',staged_at='2026-12-30T00:00:00.000000001Z');n2=packet(status='second',staged_at='2026-12-30T00:00:00.000000002Z')
    yield 'dup_nanosecond',[n1,n2],False,[],[n2]
    yield 'dup_comma_fraction',[packet(status='first',staged_at='2026-12-30T00:00:00,1Z'),packet(status='second',staged_at='2026-12-30T00:00:00,2Z')],False,[],[packet(status='second',staged_at='2026-12-30T00:00:00,2Z')]
    s1=packet(status='first',staged_at='2026-12-30T00:00:00.1234567891Z');s2=packet(status='second',staged_at='2026-12-30T00:00:00.1234567892Z')
    yield 'dup_below_nanosecond',[s1,s2],False,[],[s1]
    yield 'legacy_marker_collision',[legacy(schema_inferred=False)],False,[],REFUSE
    yield 'derived_marker_collision',[packet(staged_at=...,artifacts=[dict(file='20261230-0000-demo.md')],staged_at_source='input')],False,[],REFUSE
    for key in ('schema_inferred','staged_at_source'):
        # Open question in section 7: recorded with the proposal, refuse.
        yield 'forged_'+key,[],False,[packet(**{key:True})],REFUSE

KNOWN={
    'python':{'forged_schema_inferred','forged_staged_at_source'},
    'native':{'forged_schema_inferred','forged_staged_at_source'},
}

def main():
    failed=False
    with tempfile.TemporaryDirectory() as tmp:
        d=P(tmp);key=d/'key';key.write_text(os.urandom(32).hex());key.chmod(0o600)
        node=os.environ.get('NODE','node')
        writers=[('native',[os.environ.get('DOST_SEAL','./dost-seal'),'pack']),('python',[sys.executable,'-IB','pack.py'])]
        w=csv.writer(sys.stdout);w.writerow(['writer','case','rule','observed','verdict','superseded_reported','diagnostic'])
        for name,embedded,raw,external,want in cases():
            data=dict(now_ts=1800000000,lanes=[dict(slug='demo',group='G',commits=[],sessions=[])],proof_packets=embedded)
            if name in ('long_existing_lane','control_existing_lane'):
                data['lanes'].append(dict(slug=embedded[0]['project'],group='G',commits=[],sessions=[]))
            src=d/(name+'.in');src.write_text(json.dumps(data) if raw else '<script>const DATA = '+json.dumps(data)+';</script>')
            args=[]
            for i,p in enumerate(external):
                f=d/f'{name}.{i}.json';f.write_text(json.dumps(p));args+=['--proof',f]
            for writer,cmd in writers:
                out=d/f'{name}.{writer}'
                run=subprocess.run(cmd+[src,out,'--key-file',key,*args],capture_output=True,text=True)
                if run.returncode:
                    got=REFUSE;assert not out.exists(),(writer,name,'output left after refusal')
                else:
                    read=subprocess.run([node,'conformance.mjs',out,key],check=True,capture_output=True,text=True)
                    rows=json.loads(read.stdout)
                    got=[x['record'] for x in rows]
                    if any(row['lane'] != row['record']['project'].split('/')[0] for row in rows):
                        failed=True
                        w.writerow([writer,name,'project lane','wrong lane','UNEXPECTED','','project binding mismatch'])
                        continue
                # Until the marker policy is decided, accepted input must retain its value.
                if name.startswith('forged_') and got is not REFUSE and got != external:
                    failed=True
                    w.writerow([writer,name,'preserve input','changed','UNEXPECTED','','provenance marker changed'])
                    continue
                if name.startswith('entry_'):
                    entry_path=str(d/f'{name}.0.json') if name=='entry_external' else str(src)
                    if 'proof.schema' not in run.stderr or entry_path not in run.stderr:
                        failed=True
                        w.writerow([writer,name,'schema diagnostic','missing','UNEXPECTED','','invalid packet entry'])
                        continue
                if name in ('legacy_raw','legacy_external','foreign_schema','null_schema','schema_bad_second'):
                    expected_path=str(d/f'{name}.0.json') if name in ('legacy_external','schema_bad_second') else str(src)
                    if 'proof.schema' not in run.stderr or expected_path not in run.stderr or 'schema' not in run.stderr:
                        failed=True
                        w.writerow([writer,name,'schema diagnostic','missing','UNEXPECTED','','missing code or origin'])
                        continue
                field_cases={'legacy_blank_status':('proof.field','status',str(src)), 'blank_task':('proof.field','task_id',str(src)), 'external_blank_project':('proof.field','project',str(d/f'{name}.0.json')), 'external_bad_lane':('proof.project','project',str(d/f'{name}.0.json')), 'blank_lane':('proof.project','project',str(src)), 'long_lane':('proof.project','project',str(src)), 'one_bad_of_two':('proof.field','task_id',str(src))}
                if name in field_cases:
                    code,field,path=field_cases[name]
                    if code not in run.stderr or field not in run.stderr or path not in run.stderr:
                        failed=True
                        w.writerow([writer,name,'field diagnostic','missing','UNEXPECTED','','missing code, field or origin'])
                        continue
                if name.startswith('time_') and want is REFUSE:
                    source=str(d/f'{name}.0.json') if name=='time_external_bad' else str(src)
                    if 'proof.time' not in run.stderr or 'staged_at' not in run.stderr or source not in run.stderr or 'PRIVATE-CONTENT-CANARY' in run.stderr:
                        failed=True
                        w.writerow([writer,name,'time diagnostic','missing','UNEXPECTED','','bad code, field or origin'])
                        continue
                if name in ('legacy_marker_collision','derived_marker_collision'):
                    field='schema_inferred' if name=='legacy_marker_collision' else 'staged_at_source'
                    if 'proof.provenance' not in run.stderr or field not in run.stderr or str(src) not in run.stderr:
                        failed=True
                        w.writerow([writer,name,'provenance diagnostic','missing','UNEXPECTED','','missing code, field or origin'])
                        continue
                met=got==want
                verdict='PASS' if met else 'KNOWN_GAP'
                if met==(name in KNOWN[writer]):
                    verdict='UNEXPECTED';failed=True
                dropped=len(embedded)+len(external)-len(got or [])
                reported=('yes' if 'superseded' in run.stderr.lower() else 'no') if got is not REFUSE and dropped else ''
                if name.startswith('dup_') and got is not REFUSE:
                    reports=[json.loads(line.removeprefix('proof superseded: ')) for line in run.stderr.splitlines() if line.startswith('proof superseded: ')]
                    summary=f'proofs: read {len(embedded)+len(external)}, published {len(got)}, superseded {dropped}'
                    pairs=([(0,1),(1,2)] if name=='dup_chain' else [(1,0),(2,0)] if name=='dup_late_older' else [(0,1)] if name in ('dup_newer_second','dup_newer_offset','dup_nanosecond','dup_comma_fraction','dup_raw_external','dup_derived_time') else [(1,0)])
                    sources=[dict(kind='raw' if raw else 'embedded',path=str(src),index=i) for i in range(len(embedded))]+[dict(kind='proof',path=str(d/f'{name}.{i}.json')) for i in range(len(external))]
                    packets=embedded+external
                    expected_reports=[dict(index=i,by=j,project=packets[i]['project'],task_id=packets[i]['task_id'],staged_at=packets[i].get('staged_at','2026-12-30T00:00:00Z'),origin=sources[i],replaced_by=sources[j]) for i,j in pairs]
                    if reports != expected_reports or summary not in run.stderr.splitlines():
                        verdict='UNEXPECTED';failed=True
                lines=run.stderr.strip().splitlines()
                w.writerow([writer,name,'refuse' if want is REFUSE else 'accept','refuse' if got is REFUSE else 'accept',verdict,reported,lines[-1][:100] if lines else ''])
        # A present malformed container is refused; an absent container is allowed.
        external_proof=d/'container-proof.json'
        external_proof.write_text(json.dumps(packet()))
        for label, container in [('null', None), ('object', {}), ('string', 'not-an-array'), ('number', 0), ('absent', ...)]:
            for raw in (False, True):
                src=d/f'container-{label}-{raw}.in'
                data=dict(now_ts=1800000000,lanes=[dict(slug='demo',group='G',commits=[],sessions=[])])
                if container is not ...:
                    data['proof_packets']=container
                src.write_text(json.dumps(data) if raw else '<script>const DATA = '+json.dumps(data)+';</script>')
                for writer,cmd in writers:
                    out=d/f'container-{label}-{raw}-{writer}'
                    run=subprocess.run(cmd+[src,out,'--key-file',key,'--proof',external_proof],capture_output=True)
                    accepted=run.returncode==0 and out.exists()
                    if accepted != (label=='absent') or (run.returncode!=0 and out.exists()):
                        failed=True
                        w.writerow([writer,'container_'+label,'accept' if label=='absent' else 'refuse','accept' if accepted else 'refuse','UNEXPECTED','','proof container'])
                    else:
                        w.writerow([writer,'container_'+label,'accept' if label=='absent' else 'refuse','accept' if accepted else 'refuse','PASS','',''])
        # A rejected or otherwise refused export must not replace an existing archive.
        src=d/'existing-output.in'
        data=dict(now_ts=1800000000,lanes=[dict(slug='demo',group='G',commits=[],sessions=[])],proof_packets=[packet()])
        src.write_text(json.dumps(data))
        for writer,cmd in writers:
            for invalid in (False, True):
                data['proof_packets'][0]['schema']='invalid' if invalid else 'zeo.proof-packet/v1'
                src.write_text(json.dumps(data))
                out=d/f'existing-{writer}-{invalid}'
                sentinel=b'previous archive bytes\x00\xff'
                out.write_bytes(sentinel)
                run=subprocess.run(cmd+[src,out,'--key-file',key],capture_output=True)
                if run.returncode==0 or out.read_bytes()!=sentinel:
                    failed=True
                    w.writerow([writer,'existing_output_invalid' if invalid else 'existing_output_valid','preserve','changed','UNEXPECTED','','existing output was replaced or accepted'])
                else:
                    w.writerow([writer,'existing_output_invalid' if invalid else 'existing_output_valid','preserve','preserve','PASS','',''])
    sys.exit(failed)

main()
