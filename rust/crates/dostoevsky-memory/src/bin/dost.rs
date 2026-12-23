#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {
    eprintln!("dost requires Linux");
    std::process::exit(2)
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        dostoevsky_memory::provenance::print(env!("CARGO_BIN_NAME"));
        return Ok(());
    }
    use dostoevsky_memory::index::segments::bundle::*;
    use std::{io::Write, path::Path};
    let args: Vec<_> = std::env::args().skip(1).collect();
    let v: Vec<_> = args.iter().map(String::as_str).collect();
    match v.as_slice(){
 ["repair-visible",dir,store,receipt,flag] if matches!(*flag,"--anchored"|"--full-scrub")=>{println!("{}",LiveStore::repair_mode(Path::new(dir),store,receipt,*flag=="--anchored")?);}
 ["repair-visible",dir,store,receipt]=>{println!("{}",LiveStore::repair_visible(Path::new(dir),store,receipt)?);}
 ["put",dir,store,key,n,text]=>{
 if store.is_empty()||store.len()>128||!store.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-".contains(&b)){return Err("invalid namespace".into());}
 if let Some(uri)=LiveStore::try_direct_put(Path::new(dir),store,key,n.parse()?,text.as_bytes())?{println!("{uri}");return Ok(())}
 let mut clock=std::time::Instant::now();
 let mut mark=|label:&str|{if std::env::var_os("DOST_PROFILE").is_some(){eprintln!("{label}_ms={:.3}",clock.elapsed().as_secs_f64()*1000.);}clock=std::time::Instant::now();};
 let mut w=LiveStore::open(Path::new(dir))?;
 mark("open");
 let i=w.put_auto(key,text.as_bytes(),Some(n.parse()?),"doc")?;
 mark("publish_including_wal");
 let uri=w.acknowledge(store,i.try_into()?)?;
 mark("ack_including_anchor");
 println!("{uri}");
 }
 ["export",dir,out,store,n]=>{
 let mut w=LiveStore::open(Path::new(dir))?;
 println!("{}",w.freeze_export()?.export(Path::new(out),store,n.parse()?)?);
 }
 ["search",file,pin,terms @ ..] if !terms.is_empty()=>{
 let m=SnapshotFile::open_readonly(Path::new(file),Some(pin))?.mount()?;
 for hit in m.live(terms,100)?.results{println!("{}",m.logical_uri(hit.offset.try_into()?)?);}
 }
 ["inspect",uri,file,pin]=>{
 let m=SnapshotFile::open_readonly(Path::new(file),Some(pin))?.mount()?;
 let x=m.inspect_uri_indexed(uri)?;
 println!("state={:?} key={:?} high_water={} cut={}",x.state,x.key,x.high_water,x.checked_cut);
 for w in x.winners{println!("winner={}",w.uri.ok_or("missing winner URI")?);}
 }
 ["hold",dir]=>{
 let _owner=LiveStore::open(Path::new(dir))?;
 println!("ready"); std::io::stdout().flush()?;
 std::io::stdin().read_line(&mut String::new())?;
 }
 ["probe",file,pin]=>{
 let m=SnapshotFile::open_readonly(Path::new(file),Some(pin))?.mount()?;
 let uri=if let Ok(prefix)=std::env::var("DOST_PROBE_URI"){prefix}else{m.logical_uri(0)?};
 let mut times=vec![];
 for _ in 0..101{
 let start=std::time::Instant::now();
 let x=m.inspect_uri_indexed(&uri)?;
 times.push(start.elapsed().as_micros());
 assert_eq!(x.offset,0);
 }
 let first=times.remove(0);times.sort_unstable();
 println!("uri={uri} first_us={first} warm_median_us={} warm_p95_us={}",times[49],times[94]);
 }
 _=>return Err("usage: dost repair-visible DIR STORE LATEST_URI [--full-scrub|--anchored] | put DIR STORE KEY ORDER TEXT | export DIR FILE STORE GENERATION | search FILE PIN TERM... | inspect URI FILE PIN".into())
 }
    Ok(())
}
