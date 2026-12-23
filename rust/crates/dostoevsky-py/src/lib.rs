//! The Python binding: the node of `dostoevsky-core` as the Python module `pydostoevsky`.
//!
//! There is no Go binding to mirror. The reference is the Go engine itself: `tests/driver.py` answers the
//! conformance driver's lines through this module, and `scripts/python_binding_compare.py` compares it with
//! `cmd/dost-conform`, reply for reply and file for file. See `README.md` beside this crate for the calls, and
//! `rust/PORT-NOTES.md` (row 14a) for what the module does not expose.
//!
//! Every call into the engine is made detached from the interpreter, so that other Python threads run while a
//! publish waits for its sync. A value or a state is copied once on its way in and once on its way out.

use dostoevsky_core::batch::Limits;
use dostoevsky_core::errors;
use dostoevsky_core::node::{self as engine, Config, Context, Message, Partition};
use dostoevsky_core::publish_batch::Publication;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pyo3::create_exception!(
    pydostoevsky,
    Error,
    PyException,
    "A refusal of the engine. `code` is the engine's name for it (`invalid`, `conflict`, `empty`, `closed`, ...; \
     `other` for an error no caller can test for) and the text is the engine's message."
);

/// The engine's error as the module's exception, with the code the conformance driver reports for it.
fn refusal(py: Python<'_>, e: errors::Error) -> PyErr {
    let raised = Error::new_err(e.message().to_string());
    match raised.value(py).setattr("code", e.code()) {
        Ok(()) => raised,
        Err(failed) => failed,
    }
}

fn done<T>(py: Python<'_>, outcome: errors::Result<T>) -> PyResult<T> {
    outcome.map_err(|e| refusal(py, e))
}

/// One stored record. `value` is `None` for a record published with no value, which the engine keeps apart from
/// an empty one. `time_ns` is the record's time in nanoseconds since the Unix epoch.
#[pyclass(name = "Record", module = "pydostoevsky", frozen)]
struct PyRecord {
    #[pyo3(get)]
    topic: String,
    #[pyo3(get)]
    partition: i64,
    #[pyo3(get)]
    offset: i64,
    #[pyo3(get)]
    key: String,
    value: Option<Vec<u8>>,
    #[pyo3(get)]
    id: String,
    #[pyo3(get)]
    time_ns: i64,
}

#[pymethods]
impl PyRecord {
    #[getter]
    fn value<'py>(&self, py: Python<'py>) -> Option<Bound<'py, PyBytes>> {
        self.value.as_deref().map(|bytes| PyBytes::new(py, bytes))
    }

    fn __repr__(&self) -> String {
        let value = match &self.value {
            Some(bytes) => format!("{} bytes", bytes.len()),
            None => "None".to_string(),
        };
        format!(
            "Record(topic={:?}, partition={}, offset={}, key={:?}, id={:?}, value={}, time_ns={})",
            self.topic, self.partition, self.offset, self.key, self.id, value, self.time_ns
        )
    }
}

/// The time is Go's `UnixNano`, which wraps for a time an i64 of nanoseconds cannot hold; so does this.
fn record_of(r: engine::Record) -> PyRecord {
    let time_ns = r
        .time
        .seconds
        .wrapping_mul(1_000_000_000)
        .wrapping_add(i64::from(r.time.nanoseconds));
    PyRecord {
        value: r.value.get().map(<[u8]>::to_vec),
        topic: r.topic,
        partition: r.number,
        offset: r.offset,
        key: r.key,
        id: r.id,
        time_ns,
    }
}

fn records_of(records: Vec<engine::Record>) -> Vec<PyRecord> {
    records.into_iter().map(record_of).collect()
}

fn bytes_of<'py>(py: Python<'py>, bytes: Option<Vec<u8>>) -> Option<Bound<'py, PyBytes>> {
    bytes.map(|b| PyBytes::new(py, &b))
}

/// One open store. A directory has one open writer.
#[pyclass(name = "Node", module = "pydostoevsky", frozen)]
struct PyNode {
    node: Arc<engine::Node>,
}

/// Creates or recovers a store in `dir` and returns its node. `node` is this node's name, `nodes` the names of
/// all nodes, `topics` maps each topic to its number of partitions. `segmented` opens, or creates, a segmented
/// store; without it the store is a journal.
#[pyfunction]
#[pyo3(signature = (dir, *, node, nodes, topics, segmented = false))]
fn open(
    py: Python<'_>,
    dir: PathBuf,
    node: &str,
    nodes: Option<Vec<String>>,
    topics: Option<BTreeMap<String, i64>>,
    segmented: bool,
) -> PyResult<PyNode> {
    let mut config = Config {
        node: node.to_string(),
        ..Config::default()
    };
    if let Some(names) = nodes {
        config.nodes.set(names);
    }
    // In order of name, the order Go writes a map in.
    config.topics = topics.map(|counts| counts.into_iter().collect());
    let opened = py.detach(|| {
        if segmented {
            engine::Node::open_segmented(&dir, &config)
        } else {
            engine::Node::open(&dir, &config)
        }
    });
    done(py, opened).map(|node| PyNode { node })
}

/// A node that Python lets go of without `close` is closed here. Its directory is then free for the next `open`
/// at once: without this it is free only when the engine's last holder of the node has gone too, which can be a
/// thread still finishing a group of publishes. Nothing is lost either way, a publish that returned is on disk.
///
/// The interpreter is held here, as it is whenever Python frees an object, and `close` waits for a write of
/// that node that is under way.
impl Drop for PyNode {
    fn drop(&mut self) {
        // `close` refuses nothing, and closing a node that is closed does nothing.
        let _ = self.node.close();
    }
}

#[pymethods]
impl PyNode {
    /// Publishes one record and returns it. The partition is chosen by `key`. An `id` makes a retry return the
    /// record stored before; the same `id` with another key or value is refused with `conflict`.
    #[pyo3(signature = (topic, value = None, *, key = "", id = ""))]
    fn publish(&self, py: Python<'_>, topic: &str, value: Option<&[u8]>, key: &str, id: &str) -> PyResult<PyRecord> {
        let message = Message {
            key: key.to_string(),
            value: value.map(<[u8]>::to_vec),
            id: id.to_string(),
        };
        let node = &self.node;
        done(py, py.detach(|| node.publish(&Context::background(), topic, message))).map(record_of)
    }

    /// Publishes a list of `(topic, value, key, id)` in one write and returns the records in the same order. A
    /// batch that is refused writes nothing.
    fn publish_batch<'py>(
        &self,
        py: Python<'py>,
        items: Vec<(String, Option<Bound<'py, PyBytes>>, String, String)>,
    ) -> PyResult<Vec<PyRecord>> {
        let items: Vec<Publication> = items
            .into_iter()
            .map(|(topic, value, key, id)| Publication {
                topic,
                message: Message {
                    key,
                    value: value.map(|bytes| bytes.as_bytes().to_vec()),
                    id,
                },
            })
            .collect();
        let node = &self.node;
        done(py, py.detach(|| node.publish_batch(&Context::background(), &items))).map(records_of)
    }

    /// The record at `offset`. It does not wait: an offset at the end of the log is refused with `empty`.
    fn read(&self, py: Python<'_>, topic: &str, partition: i64, offset: i64) -> PyResult<PyRecord> {
        let node = &self.node;
        let p = Partition::new(topic, partition);
        done(py, py.detach(|| node.read(&Context::background(), &p, offset, false))).map(record_of)
    }

    /// Up to `records` records from `offset` on, of at most `bytes` bytes of keys, IDs and values together.
    /// Returns the list and the offset to read from next. It does not wait.
    #[pyo3(signature = (topic, partition, offset, *, records, bytes))]
    fn read_batch(
        &self,
        py: Python<'_>,
        topic: &str,
        partition: i64,
        offset: i64,
        records: i64,
        bytes: i64,
    ) -> PyResult<(Vec<PyRecord>, i64)> {
        let node = &self.node;
        let p = Partition::new(topic, partition);
        let limits = Limits { records, bytes };
        let page = done(
            py,
            py.detach(|| node.read_batch(&Context::background(), &p, offset, limits, false)),
        )?;
        Ok((records_of(page.records), page.next))
    }

    /// What `group` committed for the partition: the next offset and the state, `(0, None)` before any commit.
    fn position<'py>(
        &self,
        py: Python<'py>,
        topic: &str,
        partition: i64,
        group: &str,
    ) -> PyResult<(i64, Option<Bound<'py, PyBytes>>)> {
        let node = &self.node;
        let p = Partition::new(topic, partition);
        let position = done(py, py.detach(|| node.position(&Context::background(), &p, group)))?;
        Ok((position.next, bytes_of(py, position.state)))
    }

    /// Commits exactly `offset` for `group`, with its state. Refused with `conflict` unless `offset` is the
    /// group's next.
    #[pyo3(signature = (topic, partition, group, offset, state = None))]
    fn commit(
        &self,
        py: Python<'_>,
        topic: &str,
        partition: i64,
        group: &str,
        offset: i64,
        state: Option<&[u8]>,
    ) -> PyResult<()> {
        let node = &self.node;
        let p = Partition::new(topic, partition);
        done(
            py,
            py.detach(|| node.commit(&Context::background(), &p, group, offset, state)),
        )
    }

    /// Commits the offsets from `offset` up to, not including, `next`, with the state after them.
    #[pyo3(signature = (topic, partition, group, offset, next, state = None))]
    #[allow(clippy::too_many_arguments)] // the engine's call takes these, and Python names them
    fn commit_batch(
        &self,
        py: Python<'_>,
        topic: &str,
        partition: i64,
        group: &str,
        offset: i64,
        next: i64,
        state: Option<&[u8]>,
    ) -> PyResult<()> {
        let node = &self.node;
        let p = Partition::new(topic, partition);
        done(
            py,
            py.detach(|| node.commit_batch(&Context::background(), &p, group, offset, next, state)),
        )
    }

    /// Reads every segment of a segmented store and checks it. A journal is refused with `invalid`.
    fn verify(&self, py: Python<'_>) -> PyResult<()> {
        let node = &self.node;
        done(py, py.detach(|| node.verify_segments(&Context::background())))
    }

    /// What opening removed: `(at, bytes)`, the place and size of an incomplete final frame; `(0, 0)` for none.
    #[getter]
    fn truncated(&self) -> (i64, i64) {
        let t = self.node.truncated();
        (t.at, t.bytes)
    }

    /// Closes the store. Closing again does nothing; any other call is then refused with `closed`.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let node = &self.node;
        done(py, py.detach(|| node.close()))
    }

    fn __enter__(slf: Bound<'_, Self>) -> Bound<'_, Self> {
        slf
    }

    fn __exit__(
        &self,
        py: Python<'_>,
        _kind: &Bound<'_, PyAny>,
        _value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) -> PyResult<bool> {
        self.close(py)?;
        Ok(false)
    }
}

/// The engine's test seam. Built only with the `seam` feature, for tests that compare bytes.
#[cfg(feature = "seam")]
#[pymodule(name = "_seam", submodule)]
mod seam {
    use dostoevsky_core::seam as engine;
    use pyo3::prelude::*;

    /// Fixes the clock and the random source: the k-th reading of the clock is `start + k * step` nanoseconds,
    /// and random bytes follow from `seed`. Call it before anything is opened.
    #[pyfunction]
    fn fix(start: i64, step: i64, seed: u64) {
        engine::fix(start, step, seed);
    }

    /// Gives the clock and the random source back to the system.
    #[pyfunction]
    fn restore() {
        engine::restore();
    }
}

/// The Rust engine of Dostoevsky: open a store, publish, read, commit.
#[pymodule(name = "pydostoevsky")]
mod binding {
    #[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
    #[pymodule_export]
    use super::bundle::{open_readonly, Hit, PyLiveStore, PySnapshot};
    #[cfg(feature = "sdk18")]
    #[pymodule_export]
    use super::sdk18::{Compartment, GroupWriter, Stream, Vault, WalError};
    #[pymodule_export]
    use super::{open, Error, PyNode, PyRecord};

    #[cfg(feature = "seam")]
    #[pymodule_export]
    use super::seam;
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
mod bundle;

#[cfg(feature = "sdk18")]
mod sdk18;
