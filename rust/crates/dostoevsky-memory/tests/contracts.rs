use dostoevsky_memory::{
    event::EventV1,
    ingest::consume,
    retrieval::{Hit, IndexStats, Retrieval, SearchRequest, TopicEvent},
};
use serde_json::{json, Value};

fn contract(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|parent| parent.join("contracts/v1/memory").join(name))
        .find(|path| path.is_file())
        .expect("missing memory contract vector");
    serde_json::from_reader(std::fs::File::open(path).unwrap()).unwrap()
}

fn fixture() -> Value {
    contract("event.json")
}

#[test]
fn reference_wire_shape_round_trips() {
    let wire = fixture();
    let event: EventV1 = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), wire);
}

#[test]
fn event_decode_vectors() {
    let vectors = contract("event-cases.json");
    let cases = vectors.as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let mut wire = fixture();
        let object = wire.pointer_mut(case["object"].as_str().unwrap()).unwrap();
        object[case["field"].as_str().unwrap()] = case["value"].clone();
        let decoded = serde_json::from_value::<EventV1>(wire);
        assert_eq!(decoded.is_ok(), case["accept"].as_bool().unwrap(), "{case}");
    }
}

#[derive(Default)]
struct Recorder(Vec<TopicEvent>);

impl Retrieval for Recorder {
    type Error = std::convert::Infallible;

    fn append(&mut self, event: TopicEvent) -> Result<(), Self::Error> {
        self.0.push(event);
        Ok(())
    }
    fn build(&mut self, _: &mut dyn Iterator<Item = TopicEvent>) -> Result<(), Self::Error> {
        unreachable!()
    }
    fn search(&self, request: &SearchRequest) -> Result<Vec<Hit>, Self::Error> {
        Ok(self.0.iter().filter(|entry| request.allowed_domains.contains(&entry.domain))
            .take(request.max_results)
            .map(|entry| Hit {
                event_id: entry.event.id.clone(),
                source: entry.event.source.clone(),
                references: entry.event.references.clone(),
                snippet: entry.event.content.clone(),
                score: 1.0,
            }).collect())
    }
    fn stats(&self) -> Result<IndexStats, Self::Error> {
        unreachable!()
    }
}

#[test]
fn consumer_appends_exact_event_with_transport_domain() {
    let event: EventV1 = serde_json::from_value(fixture()).unwrap();
    let mut backend = Recorder::default();
    consume(&mut backend, "print-room".into(), event.clone()).unwrap();
    let [received] = backend.0.as_slice() else {
        panic!("expected exactly one append")
    };
    assert_eq!(received.domain, "print-room");
    assert_eq!(received.event, event);
}

#[test]
fn empty_domains_return_no_hits_for_a_present_record() {
    let mut backend = Recorder::default();
    consume(&mut backend, "print-room".into(), serde_json::from_value(fixture()).unwrap()).unwrap();
    let mut request = SearchRequest {
        text: String::new(),
        filters: Default::default(),
        allowed_domains: Default::default(),
        max_results: 10,
        max_bytes: 4096,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(1),
    };
    assert!(backend.search(&request).unwrap().is_empty());
    request.allowed_domains.insert("print-room".into());
    assert_eq!(backend.search(&request).unwrap()[0].event_id, "decision-12");
}
