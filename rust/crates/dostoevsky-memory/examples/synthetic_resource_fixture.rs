//! Synthetic fixture driver. Resource enforcement belongs to the independent harness.
//! Do not run setup or cells without the approved fail-closed controls.
use dostoevsky_format::sha256;
use dostoevsky_memory::{
    self as memory,
    index::{self, IndexReader, RankMode, SearchOptions, SearchResult},
    SnapshotPin,
};
use std::{collections::HashSet, env, error::Error, fs, path::Path};

const BODY: &[u8] = b"quartz cobalt marker\n";

fn fail(s: &str) -> Box<dyn Error> {
    s.to_owned().into()
}
fn field(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u64).to_be_bytes());
    out.extend_from_slice(value);
}
fn number(out: &mut Vec<u8>, value: usize) {
    out.extend_from_slice(&(value as u64).to_be_bytes());
}
fn result_bytes(out: &mut Vec<u8>, result: &SearchResult) -> Result<(), Box<dyn Error>> {
    field(out, result.snapshot.as_bytes());
    number(out, result.terms.len());
    for term in &result.terms {
        field(out, term.as_bytes());
    }
    number(out, result.total);
    number(out, result.results.len());
    for hit in &result.results {
        field(out, hit.key.as_bytes());
        field(out, hit.revision_id.as_bytes());
        out.extend_from_slice(&hit.order.to_be_bytes());
        field(out, hit.path.as_bytes());
        field(out, hit.sha256.as_bytes());
        match hit.score {
            None => out.push(0),
            Some(score) if score.is_finite() => {
                out.push(1);
                out.extend_from_slice(&score.to_bits().to_be_bytes());
            }
            Some(_) => return Err(fail("non-finite score")),
        }
    }
    number(out, result.warnings.len());
    for warning in &result.warnings {
        field(out, warning.as_bytes());
    }
    Ok(())
}
fn receipt_bytes(depth: usize, phrases: &[SearchResult], fused: &SearchResult) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = b"dostoevsky-synthetic-rrf-receipt-v1\0".to_vec();
    number(&mut bytes, depth);
    number(&mut bytes, phrases.len());
    for phrase in phrases {
        result_bytes(&mut bytes, phrase)?;
    }
    result_bytes(&mut bytes, fused)?;
    Ok(bytes)
}
fn setup(dir: &Path) -> Result<(), Box<dyn Error>> {
    // Refuse an existing path: never append to or delete a previous fixture.
    fs::create_dir(dir)?;
    let node = memory::open(dir)?;
    let hash = sha256::hex(&sha256::digest(BODY));
    println!("fixture-v1\tkey\tlength\tbody-sha256\trevision-id");
    let mut ids = HashSet::new();
    for i in 0..1000 {
        let key = format!("probe/record/{i:04}");
        let id = format!("{key}/a/{hash}");
        if !ids.insert(id.clone()) {
            return Err(fail("duplicate identity"));
        }
        memory::PreparedPut::from_bytes(&id, &hash, BODY, 1, "probe.md")?.publish(&node)?;
        println!("record\t{key}\t{}\t{hash}\t{id}", BODY.len());
    }
    let pin = memory::snapshot(&node)?;
    let stats = index::reindex(&node, dir)?;
    if stats.snapshot != pin || stats.documents != 1000 {
        return Err(fail("reindex snapshot or count mismatch"));
    }
    node.close()?;
    println!("snapshot\t{pin}");
    Ok(())
}
fn cell(dir: &Path, token: &str, phrases: usize, limit: usize) -> Result<(), Box<dyn Error>> {
    if !matches!((phrases, limit), (1, 10) | (8, 10) | (1, 1000) | (8, 1000) | (8, 0)) {
        return Err(fail("undeclared cell"));
    }
    let pin = SnapshotPin::parse(token)?;
    let node = memory::open_existing(dir)?.ok_or_else(|| fail("fixture missing"))?;
    if memory::snapshot(&node)? != token {
        return Err(fail("store snapshot mismatch"));
    }
    let mut reader = IndexReader::new(dir);
    let queries = vec!["quartz"; phrases];
    let diag = reader.search_multi_query_rrf_diagnostics(
        &node,
        &queries,
        Some(&pin),
        "probe/",
        limit,
        SearchOptions {
            rank: RankMode::Bm25,
            live_only: false,
        },
    )?;
    let depth = limit.max(200);
    if diag.candidate_depth != depth
        || diag.phrase_results.len() != phrases
        || diag.fused.snapshot != token
        || diag.fused.total != depth
        || diag.fused.results.len() != limit
    {
        return Err(fail("fused receipt mismatch"));
    }
    for p in &diag.phrase_results {
        if p.snapshot != token || p.total != 1000 || p.results.len() != depth {
            return Err(fail("phrase receipt mismatch"));
        }
    }
    let bytes = receipt_bytes(diag.candidate_depth, &diag.phrase_results, &diag.fused)?;
    node.close()?;
    println!("receipt-v1\nsnapshot\t{token}\nphrases\t{phrases}\nphrase-bytes\tquartz\nprefix\tprobe/\nrank\tbm25\nlive-only\tfalse\nlimit\t{limit}\ncandidate-depth\t{depth}\nphrase-count-each\t{depth}\nphrase-total-each\t1000\nfused-count\t{limit}\nfused-total\t{}\nordered-result-sha256\t{}", diag.fused.total, sha256::hex(&sha256::digest(&bytes)));
    Ok(())
}
fn main() -> Result<(), Box<dyn Error>> {
    let a: Vec<String> = env::args().collect();
    match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [_, "setup", dir] => setup(Path::new(dir)),
        [_, "cell", dir, pin, phrases, limit] => cell(Path::new(dir), pin, phrases.parse()?, limit.parse()?),
        _ => Err(fail(
            "usage: synthetic_resource_fixture setup NEW_DIR | cell DIR SNAPSHOT PHRASES LIMIT",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_memory::index::SearchHit;

    #[test]
    fn receipt_envelope_matches_independent_vector() {
        let empty = SearchResult {
            snapshot: "s".into(),
            terms: vec![],
            total: 0,
            results: vec![],
            warnings: vec![],
        };
        let bytes = receipt_bytes(200, std::slice::from_ref(&empty), &empty).unwrap();
        assert_eq!(bytes.len(), 134);
        assert_eq!(
            sha256::hex(&sha256::digest(&bytes)),
            "d2471f282e8bad307e3ebf0d2729e84b324d628a6eeaa2ed55d5ff416daf70fb"
        );
    }

    #[test]
    fn result_encoding_matches_independent_vector_and_rejects_nonfinite() {
        let mut result = SearchResult {
            snapshot: "s".into(),
            terms: vec!["t".into()],
            total: 1,
            results: vec![SearchHit {
                key: "k".into(),
                revision_id: "r".into(),
                order: 7,
                path: "p".into(),
                sha256: "h".into(),
                score: Some(1.5),
            }],
            warnings: vec!["w"],
        };
        let mut bytes = Vec::new();
        result_bytes(&mut bytes, &result).unwrap();
        // Independently assembled from the documented v1 fields using Python struct.pack.
        assert_eq!(
            sha256::hex(&bytes),
            concat!(
                "0000000000000001730000000000000001000000000000000174",
                "0000000000000001000000000000000100000000000000016b",
                "0000000000000001720000000000000007000000000000000170",
                "000000000000000168013ff80000000000000000000000000001",
                "000000000000000177"
            )
        );
        result.results[0].score = None;
        bytes.clear();
        result_bytes(&mut bytes, &result).unwrap();
        assert_eq!(
            sha256::hex(&bytes),
            concat!(
                "0000000000000001730000000000000001000000000000000174",
                "0000000000000001000000000000000100000000000000016b",
                "0000000000000001720000000000000007000000000000000170",
                "000000000000000168000000000000000001000000000000000177"
            )
        );
        result.results[0].score = Some(f64::NAN);
        assert!(result_bytes(&mut Vec::new(), &result).is_err());
        result.results[0].score = Some(f64::INFINITY);
        assert!(result_bytes(&mut Vec::new(), &result).is_err());
    }
}
