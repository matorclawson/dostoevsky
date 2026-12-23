use super::*;
use dostoevsky_memory::vault18 as core18;
use std::sync::Mutex;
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
        Ok(Self(core18::Vault::open(&path)?))
    }
    #[pyo3(signature=(id,key,*,persistent=None))]
    fn compartment(&self, py: Python<'_>, id: &str, key: &[u8], persistent: Option<bool>) -> PyResult<Compartment> {
        Ok(Compartment(Mutex::new(Some(py.detach(|| {
            self.0.compartment_with_persistence(id, key, persistent)
        })?))))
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
        Ok(py.detach(|| self.with(|v| v.put_many(b)))?)
    }
    #[pyo3(signature=(query,limit=10))]
    fn search(&self, py: Python<'_>, query: &str, limit: usize) -> PyResult<Vec<String>> {
        Ok(py.detach(|| self.with(|v| v.search(query, limit)))?)
    }
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        Ok(py.detach(|| self.with(|v| v.flush()))?)
    }
    fn close(&self, py: Python<'_>) {
        py.detach(|| drop(self.0.lock().unwrap_or_else(|e| e.into_inner()).take()));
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
