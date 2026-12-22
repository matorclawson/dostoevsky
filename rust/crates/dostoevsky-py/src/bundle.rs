use super::*;
use dostoevsky_memory::{
    index::segments::bundle::{with_agent_mode, LiveStore, Mounted, SnapshotFile},
    stored_content,
};
use pyo3::exceptions::{PyRuntimeError, PyValueError};

#[pyclass(module = "pydostoevsky", frozen, get_all)]
pub(super) struct Hit {
    uri: String,
    offset: i64,
    expected_id: String,
    key: String,
    revision_id: String,
    order: u64,
    path: String,
    sha256: String,
}
#[pyclass(name = "Snapshot", module = "pydostoevsky")]
pub(super) struct PySnapshot {
    inner: Option<(SnapshotFile, Mounted)>,
}
/// Open an immutable generation. Supply the exporter's independent receipt for authenticity.
#[pyfunction]
#[pyo3(signature=(path,pin=None))]
pub(super) fn open_readonly(py: Python<'_>, path: PathBuf, pin: Option<String>) -> PyResult<PySnapshot> {
    done(
        py,
        py.detach(|| {
            let s = SnapshotFile::open_readonly(&path, pin.as_deref())?;
            let m = s.mount()?;
            Ok(PySnapshot { inner: Some((s, m)) })
        }),
    )
}
fn closed() -> PyErr {
    PyRuntimeError::new_err("store closed")
}
impl PySnapshot {
    fn get(&self) -> PyResult<&(SnapshotFile, Mounted)> {
        self.inner.as_ref().ok_or_else(closed)
    }
    fn search(
        &self,
        py: Python<'_>,
        terms: Vec<String>,
        limit: usize,
        live: bool,
        before: Option<u64>,
    ) -> PyResult<Vec<Hit>> {
        if !(1..=100).contains(&limit) || terms.is_empty() {
            return Err(PyValueError::new_err("provide terms and limit 1..100"));
        }
        let m = &self.get()?.1;
        let page = done(
            py,
            py.detach(|| {
                let q = terms.iter().map(String::as_str).collect::<Vec<_>>();
                if live {
                    m.live(&q, limit)
                } else if let Some(cut) = before {
                    m.history_before(&q, limit, cut)
                } else {
                    m.history(&q, limit)
                }
            }),
        )?;
        Ok(page
            .results
            .into_iter()
            .map(|h| Hit {
                uri: m.uri(&h),
                offset: h.offset,
                expected_id: format!("{}/{}", h.revision_id, h.order),
                key: h.key,
                revision_id: h.revision_id,
                order: h.order,
                path: h.path,
                sha256: h.sha256,
            })
            .collect())
    }
}
#[pymethods]
impl PySnapshot {
    #[getter]
    fn pin(&self) -> PyResult<String> {
        Ok(self.get()?.0.root().into())
    }
    #[getter]
    fn cut(&self) -> PyResult<String> {
        Ok(self.get()?.0.cut())
    }
    #[pyo3(signature=(terms,limit=10))]
    fn live_search(&self, py: Python<'_>, terms: Vec<String>, limit: usize) -> PyResult<Vec<Hit>> {
        self.search(py, terms, limit, true, None)
    }
    #[pyo3(signature=(terms,limit=10,before_offset=None))]
    fn history_search(
        &self,
        py: Python<'_>,
        terms: Vec<String>,
        limit: usize,
        before_offset: Option<u64>,
    ) -> PyResult<Vec<Hit>> {
        self.search(py, terms, limit, false, before_offset)
    }
    /// Resolve immutable evidence against this exact snapshot, even if superseded.
    fn deref<'py>(&self, py: Python<'py>, uri: &str) -> PyResult<Bound<'py, PyBytes>> {
        let m = &self.get()?.1;
        let body = done(py, py.detach(|| m.deref_uri(uri)))?;
        Ok(PyBytes::new(py, &body))
    }
    fn read_checked<'py>(&self, py: Python<'py>, offset: u64, expected_id: &str) -> PyResult<Bound<'py, PyBytes>> {
        let m = &self.get()?.1;
        let value = done(py, py.detach(|| m.read_checked(offset, expected_id)))?;
        let (_, body) = stored_content(&value).ok_or_else(|| PyValueError::new_err("missing body"))?;
        Ok(PyBytes::new(py, body))
    }
    fn verify_all(&self, py: Python<'_>) -> PyResult<()> {
        let s = &self.get()?.0;
        done(py, py.detach(|| s.verify_all()))
    }
    fn close(&mut self) {
        self.inner = None
    }
    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        slf.get()?;
        Ok(slf)
    }
    fn __exit__(&mut self, _kind: &Bound<'_, PyAny>, _value: &Bound<'_, PyAny>, _trace: &Bound<'_, PyAny>) {
        self.close()
    }
}

#[pyclass(name = "LiveStore", module = "pydostoevsky")]
pub(super) struct PyLiveStore {
    writer: Option<LiveStore>,
    directory: Option<PathBuf>,
    agent: bool,
}
#[pymethods]
impl PyLiveStore {
    #[new]
    #[pyo3(signature=(directory, *, shared=true, eager_checkpoints=false))]
    fn new(py: Python<'_>, directory: PathBuf, shared: bool, eager_checkpoints: bool) -> PyResult<Self> {
        let agent = !eager_checkpoints;
        let directory = std::path::absolute(directory)?;
        let writer = if shared {
            None
        } else {
            Some(done(
                py,
                py.detach(|| with_agent_mode(agent, || LiveStore::open(&directory))),
            )?)
        };
        Ok(Self {
            writer,
            directory: Some(directory),
            agent,
        })
    }
    #[pyo3(signature=(key,body,order=None,path="doc"))]
    fn put(&mut self, py: Python<'_>, key: &str, body: &[u8], order: Option<u64>, path: &str) -> PyResult<i64> {
        let dir = self.directory.as_ref().ok_or_else(closed)?;
        let agent = self.agent;
        if self.writer.is_none() && agent && path == "doc" {
            if let Some(n) = order {
                let result = done(
                    py,
                    py.detach(|| with_agent_mode(true, || LiveStore::try_direct_put(dir, "default", key, n, body))),
                )?;
                if let Some(uri) = result {
                    return uri
                        .rsplit_once('/')
                        .and_then(|(_, s)| s.split_once('#'))
                        .and_then(|(n, _)| n.parse().ok())
                        .ok_or_else(|| PyRuntimeError::new_err("invalid committed reference"));
                }
            }
        }
        let writer = &mut self.writer;
        done(
            py,
            py.detach(|| {
                with_agent_mode(agent, || {
                    let mut owned;
                    let w = match writer {
                        Some(w) => w,
                        None => {
                            owned = LiveStore::open(dir)?;
                            &mut owned
                        }
                    };
                    let off = w.put_auto(key, body, order, path)?;
                    w.acknowledge("default", off as u64)?;
                    Ok(off)
                })
            }),
        )
    }
    /// Capture the current cut and rebuild privately. Set private=False to drain in place.
    #[pyo3(signature=(path,store_id="default",generation=1,*,private=true))]
    fn export(
        mut slf: PyRefMut<'_, Self>,
        py: Python<'_>,
        path: PathBuf,
        store_id: &str,
        generation: u64,
        private: bool,
    ) -> PyResult<String> {
        let agent = slf.agent;
        let mut owned;
        let w = if slf.writer.is_none() {
            let dir = slf.directory.as_ref().ok_or_else(closed)?;
            owned = done(py, py.detach(|| with_agent_mode(agent, || LiveStore::open(dir))))?;
            &mut owned
        } else {
            slf.writer.as_mut().ok_or_else(closed)?
        };
        if !private {
            return done(py, py.detach(|| w.export(&path, store_id, generation)));
        }
        let cut = done(py, w.capture())?;
        drop(slf);
        done(py, py.detach(move || cut.export(&path, store_id, generation)))
    }
    fn close(&mut self, py: Python<'_>) -> PyResult<()> {
        self.directory = None;
        if let Some(mut w) = self.writer.take() {
            done(py, py.detach(move || w.flush()))?
        }
        Ok(())
    }
    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        slf.directory.as_ref().ok_or_else(closed)?;
        Ok(slf)
    }
    fn __exit__(
        &mut self,
        py: Python<'_>,
        _kind: &Bound<'_, PyAny>,
        _value: &Bound<'_, PyAny>,
        _trace: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        self.close(py)
    }
}
