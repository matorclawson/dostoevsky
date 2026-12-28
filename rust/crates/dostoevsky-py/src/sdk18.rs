use super::*;
use dostoevsky_memory::vault18 as core18;
use std::sync::Mutex;
pyo3::create_exception!(
    pydostoevsky,
    WalError,
    pyo3::exceptions::PyOSError,
    "A durability fault of a compartment. `code` is its stable name; the two faults with a position carry it too."
);
/// An I/O result of the engine as Python raises it: a `WalError` where the engine names the fault.
fn raised(e: std::io::Error) -> PyErr {
    use core18::WalFault;
    let Some(fault) = WalFault::of(&e) else {
        return e.into();
    };
    let err = WalError::new_err(e.to_string());
    let set = Python::attach(|py| {
        let v = err.value(py);
        v.setattr("code", fault.code())?;
        match fault {
            WalFault::CorruptWalTail {
                last_verified_seq,
                byte_offset,
            } => {
                v.setattr("last_verified_seq", last_verified_seq)?;
                v.setattr("byte_offset", byte_offset)
            }
            WalFault::WalTruncatedBelowCheckpoint {
                expected_seq,
                observed_seq,
                expected_end,
                observed_bytes,
            } => {
                v.setattr("expected_seq", expected_seq)?;
                v.setattr("observed_seq", observed_seq)?;
                v.setattr("expected_end", expected_end)?;
                v.setattr("observed_bytes", observed_bytes)
            }
            _ => Ok(()),
        }
    });
    set.err().unwrap_or(err)
}
#[pyclass(module = "pydostoevsky")]
pub struct Vault(core18::Vault);
#[pyclass(module = "pydostoevsky")]
pub struct Compartment(Mutex<Option<core18::Compartment>>);
#[pymethods]
impl Vault {
    #[pyo3(signature=(id,key,*,lossy=false,quota=16777216))]
    fn stream(&self, id: &str, key: &[u8], lossy: bool, quota: u64) -> PyResult<Stream> {
        Ok(Stream(Mutex::new(Some(self.0.stream(id, key, lossy, quota)?))))
    }
    #[staticmethod]
    fn open(path: PathBuf) -> PyResult<Self> {
        Ok(Self(core18::Vault::open(&path).map_err(raised)?))
    }
    fn durability_scope(&self) -> PyResult<&'static str> {
        Ok(self.0.info().map_err(raised)?.durability_scope)
    }
    fn create_new(&self, py: Python<'_>, id: &str, key: &[u8]) -> PyResult<Compartment> {
        Ok(Compartment(Mutex::new(Some(
            py.detach(|| self.0.create_new(id, key)).map_err(raised)?,
        ))))
    }
    fn open_existing(&self, py: Python<'_>, id: &str, key: &[u8]) -> PyResult<Compartment> {
        Ok(Compartment(Mutex::new(Some(
            py.detach(|| self.0.open_existing(id, key)).map_err(raised)?,
        ))))
    }
    /// A handle for documents and ranked search only, which builds no plain index: `search` on it fails.
    #[pyo3(signature=(id,key,*,create=false))]
    fn ranked_only(&self, py: Python<'_>, id: &str, key: &[u8], create: bool) -> PyResult<Compartment> {
        Ok(Compartment(Mutex::new(Some(
            py.detach(|| self.0.ranked_only(id, key, create)).map_err(raised)?,
        ))))
    }
    #[pyo3(signature=(id,key,*,persistent=None))]
    fn compartment(&self, py: Python<'_>, id: &str, key: &[u8], persistent: Option<bool>) -> PyResult<Compartment> {
        Ok(Compartment(Mutex::new(Some(
            py.detach(|| self.0.compartment_with_persistence(id, key, persistent))
                .map_err(raised)?,
        ))))
    }
}
impl Compartment {
    fn with<T>(&self, op: impl FnOnce(&mut core18::Compartment) -> std::io::Result<T>) -> std::io::Result<T> {
        op(self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .as_mut()
            .ok_or_else(|| std::io::Error::other("closed"))?)
    }
}
#[pymethods]
impl Compartment {
    fn put_many(&self, py: Python<'_>, batch: &Bound<'_, PyAny>) -> PyResult<u64> {
        let copy;
        let b = if let Ok(b) = batch.cast::<PyBytes>() {
            b.as_bytes()
        } else {
            copy = batch.call_method0("tobytes")?;
            copy.cast::<PyBytes>()?.as_bytes()
        };
        py.detach(|| self.with(|v| v.put_many(b))).map_err(raised)
    }
    #[pyo3(signature=(query,limit=10))]
    fn search(&self, py: Python<'_>, query: &str, limit: usize) -> PyResult<Vec<String>> {
        py.detach(|| self.with(|v| v.search(query, limit))).map_err(raised)
    }
    #[pyo3(signature=(rows,**options))]
    fn put_documents(
        &self,
        py: Python<'_>,
        rows: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "put")?;
        q.set_item("rows", rows)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(query,**options))]
    fn search_ranked(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "rank")?;
        q.set_item("query", query)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(queries,**options))]
    fn search_many(
        &self,
        py: Python<'_>,
        queries: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "many")?;
        q.set_item("queries", queries)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(id,version,start,max_bytes,**options))]
    fn read_body_range(
        &self,
        py: Python<'_>,
        id: &Bound<'_, PyAny>,
        version: &Bound<'_, PyAny>,
        start: &Bound<'_, PyAny>,
        max_bytes: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "range")?;
        q.set_item("id", id)?;
        q.set_item("version", version)?;
        q.set_item("start", start)?;
        q.set_item("max_bytes", max_bytes)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(session,anchor_turn,before,after,max_bytes,**options))]
    #[allow(clippy::too_many_arguments)] // one parameter for each argument Python passes
    fn scroll_around(
        &self,
        py: Python<'_>,
        session: &Bound<'_, PyAny>,
        anchor_turn: &Bound<'_, PyAny>,
        before: &Bound<'_, PyAny>,
        after: &Bound<'_, PyAny>,
        max_bytes: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "scroll")?;
        q.set_item("session", session)?;
        q.set_item("anchor_turn", anchor_turn)?;
        q.set_item("before", before)?;
        q.set_item("after", after)?;
        q.set_item("max_bytes", max_bytes)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(id,**options))]
    fn get_current_facts(
        &self,
        py: Python<'_>,
        id: &Bound<'_, PyAny>,
        options: Option<&Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let q = pyo3::types::PyDict::new(py);
        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                q.set_item(k, v)?;
            }
        }
        q.set_item("op", "facts")?;
        q.set_item("id", id)?;
        self.ranked_json(py, &q)
    }
    #[pyo3(signature=(id,order,text="",*,retract=None,source="user"))]
    fn put_fact(
        &self,
        py: Python<'_>,
        id: &str,
        order: u64,
        text: &str,
        retract: Option<&str>,
        source: &str,
    ) -> PyResult<Py<PyAny>> {
        let r = pyo3::types::PyDict::new(py);
        r.set_item("id", id)?;
        r.set_item("order", order)?;
        r.set_item("text", text)?;
        r.set_item("source", source)?;
        r.set_item("fact", true)?;
        if let Some(t) = retract {
            r.set_item("retract", t)?;
        }
        let q = pyo3::types::PyDict::new(py);
        q.set_item("op", "put")?;
        q.set_item("rows", vec![r])?;
        self.ranked_json(py, &q)
    }
    /// Select the experimental paged checkpoint for this handle. Resets the mounted view.
    fn experimental_paged_ranked(&self, py: Python<'_>, on: bool) -> PyResult<()> {
        py.detach(|| {
            self.with(|v| {
                v.experimental_paged_ranked(on);
                Ok(())
            })
        })
        .map_err(raised)
    }
    /// Saves the ranked view for the current commit, so that a later open loads it.
    #[pyo3(signature=(analyzer="unicode1"))]
    fn flush_ranked(&self, py: Python<'_>, analyzer: &str) -> PyResult<()> {
        py.detach(|| self.with(|v| v.flush_ranked(analyzer))).map_err(raised)
    }
    /// How the last ranked view was obtained: "cold", "rebuilt", "loaded", "saved", or "damaged" when it was
    /// rebuilt because a saved view of this commit did not verify. A file whose trailer is damaged is not
    /// recognised as a view, and reports "rebuilt".
    fn rank_status(&self, py: Python<'_>) -> PyResult<&'static str> {
        py.detach(|| self.with(|v| Ok(v.rank_status()))).map_err(raised)
    }
    /// Reads and authenticates every page of a loaded ranked view.
    fn scrub_ranked(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| self.with(|v| v.scrub_ranked())).map_err(raised)
    }
    /// The WAL checkpoint slots that did not authenticate at open.
    fn degraded_slots(&self, py: Python<'_>) -> PyResult<u8> {
        py.detach(|| self.with(|v| Ok(v.degraded_slots()))).map_err(raised)
    }
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| self.with(|v| v.flush())).map_err(raised)
    }
    fn close(&self, py: Python<'_>) {
        py.detach(|| drop(self.0.lock().unwrap_or_else(|e| e.into_inner()).take()));
    }
    /// Hands the compartment to a group writer that threads share; this object is closed.
    #[allow(clippy::wrong_self_convention)] // Python shares the object, so the method cannot take it by value
    fn into_writer(&self, py: Python<'_>) -> PyResult<GroupWriter> {
        let writer = py.detach(|| {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .ok_or_else(|| std::io::Error::other("closed"))?
                .into_writer()
        });
        Ok(GroupWriter(writer.map_err(raised)?))
    }
}
/// Concurrent callers share one writer: batches that are waiting together share a sync.
#[pyclass(module = "pydostoevsky")]
pub struct GroupWriter(core18::GroupWriter);
#[pymethods]
impl GroupWriter {
    fn put_many(&self, py: Python<'_>, batch: &[u8]) -> PyResult<u64> {
        py.detach(|| self.0.put_many(batch)).map_err(raised)
    }
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| self.0.flush()).map_err(raised)
    }
    fn close(&self, py: Python<'_>) {
        py.detach(|| self.0.close());
    }
}
#[pyclass(module = "pydostoevsky")]
pub struct Stream(Mutex<Option<core18::Stream>>);
impl Stream {
    fn with<T>(&self, f: impl FnOnce(&mut core18::Stream) -> std::io::Result<T>) -> PyResult<T> {
        Ok(f(self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .as_mut()
            .ok_or_else(|| std::io::Error::other("closed"))?)?)
    }
}
#[pymethods]
impl Stream {
    fn append_many(&self, py: Python<'_>, data: &[u8]) -> PyResult<u64> {
        py.detach(|| self.with(|s| s.append_many(data)))
    }
    fn ack(&self, py: Python<'_>, seq: u64) -> PyResult<()> {
        py.detach(|| self.with(|s| s.ack(seq)))
    }
    fn needs_reconciliation(&self) -> PyResult<bool> {
        self.with(|s| Ok(s.needs_reconciliation()))
    }
    fn cursor(&self) -> PyResult<u64> {
        self.with(|s| Ok(s.acknowledged()))
    }
    fn poll<'a>(&self, py: Python<'a>, after: u64) -> PyResult<(u64, u64, Option<Bound<'a, PyBytes>>)> {
        Ok(match py.detach(|| self.with(|s| s.poll(after)))? {
            core18::Next::Batch(b) => (after + 1, after + 1, Some(PyBytes::new(py, &b))),
            core18::Next::Gap(a, z) => (a, z, None),
            core18::Next::Empty => (0, 0, None),
        })
    }
    fn close(&self) {
        drop(self.0.lock().unwrap_or_else(|e| e.into_inner()).take())
    }
}

impl Compartment {
    fn ranked_json(&self, py: Python<'_>, q: &Bound<'_, pyo3::types::PyDict>) -> PyResult<Py<PyAny>> {
        let j = py.import("json")?;
        let raw: String = j.call_method1("dumps", (q,))?.extract()?;
        let res = py.detach(|| self.with(|v| v.d0(&raw))).map_err(raised)?;
        Ok(j.call_method1("loads", (res,))?.unbind())
    }
}
