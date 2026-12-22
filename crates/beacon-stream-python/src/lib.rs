//! PyO3 bindings for the slim `beacon-stream` wheel.
//!
//! Only the `engine` half of `beacon-core` is compiled in. The PyO3 module
//! `beacon_stream._native` (behind the default `python` feature) converts
//! arguments, calls the core, and maps errors to the exception classes defined
//! in `beacon_stream/errors.py`.

#[cfg(feature = "python")]
#[pyo3::pymodule]
mod _native {
    use pyo3::prelude::*;
    use pyo3::types::{PyDict, PyList, PyString, PyTuple};

    use beacon_core::extract_json::{Kind, Select};
    use beacon_core::parse_tool_call::ToolCall;
    use beacon_core::value::Value;
    use beacon_pyconv::value_to_py;

    /// The module whose exception classes the core errors map onto.
    const ERRORS_MODULE: &str = "beacon_stream.errors";

    fn to_err(py: Python<'_>, err: beacon_core::error::BlockError) -> PyErr {
        beacon_pyconv::to_py_err(py, err, ERRORS_MODULE)
    }

    #[pymodule_export]
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    #[pyfunction]
    #[pyo3(signature = (text, select, kind, required))]
    fn extract_json<'py>(
        py: Python<'py>,
        text: &str,
        select: &str,
        kind: &str,
        required: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let select = Select::parse(select).map_err(|e| to_err(py, e))?;
        let kind = Kind::parse(kind).map_err(|e| to_err(py, e))?;
        let found = if required {
            Some(
                py.detach(|| beacon_core::extract_json::extract_required(text, select, kind))
                    .map_err(|e| to_err(py, e))?,
            )
        } else {
            py.detach(|| beacon_core::extract_json::extract(text, select, kind)).map_err(|e| to_err(py, e))?
        };
        match found {
            Some(e) => value_to_py(py, &e.value),
            None => Ok(py.None().into_bound(py)),
        }
    }

    #[pyfunction]
    #[pyo3(signature = (text, select, kind))]
    fn extract_json_detailed<'py>(
        py: Python<'py>,
        text: &str,
        select: &str,
        kind: &str,
    ) -> PyResult<Bound<'py, PyDict>> {
        let select = Select::parse(select).map_err(|e| to_err(py, e))?;
        let kind = Kind::parse(kind).map_err(|e| to_err(py, e))?;
        let e =
            py.detach(|| beacon_core::extract_json::extract_required(text, select, kind)).map_err(|e| to_err(py, e))?;
        let d = PyDict::new(py);
        d.set_item("value", value_to_py(py, &e.value)?)?;
        d.set_item("start", e.start)?;
        d.set_item("end", e.end)?;
        d.set_item("source", e.source.as_str())?;
        d.set_item("candidates", e.candidates)?;
        Ok(d)
    }

    fn call_to_py<'py>(py: Python<'py>, call: ToolCall, include_format: bool) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("name", call.name)?;
        d.set_item("arguments", value_to_py(py, &Value::Object(call.arguments))?)?;
        if include_format {
            d.set_item("format", call.format)?;
        }
        Ok(d)
    }

    #[pyfunction]
    #[pyo3(signature = (text, include_format))]
    fn parse_tool_call<'py>(py: Python<'py>, text: &str, include_format: bool) -> PyResult<Bound<'py, PyDict>> {
        let call = py.detach(|| beacon_core::parse_tool_call::parse_one(text)).map_err(|e| to_err(py, e))?;
        call_to_py(py, call, include_format)
    }

    #[pyfunction]
    #[pyo3(signature = (text, include_format))]
    fn parse_tool_calls<'py>(py: Python<'py>, text: &str, include_format: bool) -> PyResult<Bound<'py, PyList>> {
        let calls = py.detach(|| beacon_core::parse_tool_call::parse_all(text)).map_err(|e| to_err(py, e))?;
        let list = PyList::empty(py);
        for call in calls {
            list.append(call_to_py(py, call, include_format)?)?;
        }
        Ok(list)
    }

    #[pyfunction]
    fn repair_json<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyDict>> {
        let out = py.detach(|| beacon_core::repair::repair(text)).map_err(|e| to_err(py, e))?;
        let d = PyDict::new(py);
        d.set_item("value", value_to_py(py, &out.value)?)?;
        let repairs = PyList::empty(py);
        for r in &out.repairs {
            let rd = PyDict::new(py);
            rd.set_item("kind", r.kind)?;
            rd.set_item("at", r.at)?;
            rd.set_item("detail", &r.detail)?;
            repairs.append(rd)?;
        }
        d.set_item("repairs", repairs)?;
        d.set_item("incomplete", out.incomplete)?;
        Ok(d)
    }

    #[pyfunction]
    fn parse_partial<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyDict>> {
        let out = py.detach(|| beacon_core::partial::parse_partial(text));
        let d = PyDict::new(py);
        d.set_item("value", value_to_py(py, &out.value)?)?;
        d.set_item("complete", out.complete)?;
        d.set_item("consumed", out.consumed)?;
        d.set_item("in_progress", out.in_progress)?;
        Ok(d)
    }

    // ------------------------------------------------------------- streaming

    fn committed_to_py<'py>(
        py: Python<'py>,
        items: Vec<beacon_core::stream::Committed>,
    ) -> PyResult<Bound<'py, PyList>> {
        use beacon_core::stream::Committed;
        let list = PyList::empty(py);
        for item in items {
            match item {
                Committed::Item(v) => list.append(value_to_py(py, &v)?)?,
                Committed::Member(k, v) => {
                    let key = PyString::new(py, &k).into_any();
                    list.append(PyTuple::new(py, [key, value_to_py(py, &v)?])?)?;
                }
            }
        }
        Ok(list)
    }

    type JsonUpdateTuple<'py> = (bool, usize, Bound<'py, PyList>, usize);

    fn json_update<'py>(py: Python<'py>, u: beacon_core::stream::JsonUpdate) -> PyResult<JsonUpdateTuple<'py>> {
        Ok((u.complete, u.consumed, committed_to_py(py, u.committed)?, u.buffered))
    }

    /// Incremental `parse_partial` with committed top-level items. Wrapped by
    /// `beacon_stream.StreamParser`.
    #[pyclass(module = "beacon_stream._native")]
    struct JsonStream {
        inner: beacon_core::stream::JsonStream,
    }

    #[pymethods]
    impl JsonStream {
        #[new]
        fn new() -> Self {
            JsonStream { inner: beacon_core::stream::JsonStream::new() }
        }

        /// Returns `(complete, consumed, committed, buffered_bytes)`.
        fn feed<'py>(&mut self, py: Python<'py>, chunk: &str) -> PyResult<JsonUpdateTuple<'py>> {
            // Holds the GIL on purpose: `feed` borrows `self` mutably, so detaching
            // would make concurrent feeds on one object raise "Already borrowed".
            let u = self.inner.feed(chunk).map_err(|e| to_err(py, e))?;
            json_update(py, u)
        }

        fn close<'py>(&mut self, py: Python<'py>) -> PyResult<JsonUpdateTuple<'py>> {
            json_update(py, self.inner.close())
        }

        /// `parse_partial(...).value` of the first `buffered` bytes.
        fn value_at<'py>(&self, py: Python<'py>, buffered: usize) -> PyResult<Bound<'py, PyAny>> {
            value_to_py(py, &self.inner.value_at(buffered))
        }

        #[getter]
        fn closed(&self) -> bool {
            self.inner.is_closed()
        }

        #[getter]
        fn buffered_chars(&self) -> usize {
            self.inner.buffered_chars()
        }

        #[getter]
        fn emitted(&self) -> usize {
            self.inner.emitted()
        }
    }

    /// Streaming tool-call detection. Wrapped by `beacon_stream.StreamToolCalls`.
    #[pyclass(module = "beacon_stream._native")]
    struct ToolCallStream {
        inner: beacon_core::stream::ToolCallStream,
        include_format: bool,
    }

    impl ToolCallStream {
        fn calls<'py>(&self, py: Python<'py>, calls: Vec<ToolCall>) -> PyResult<Bound<'py, PyList>> {
            let list = PyList::empty(py);
            for call in calls {
                list.append(call_to_py(py, call, self.include_format)?)?;
            }
            Ok(list)
        }
    }

    #[pymethods]
    impl ToolCallStream {
        #[new]
        #[pyo3(signature = (include_format))]
        fn new(include_format: bool) -> Self {
            ToolCallStream { inner: beacon_core::stream::ToolCallStream::new(), include_format }
        }

        fn feed<'py>(&mut self, py: Python<'py>, chunk: &str) -> PyResult<Bound<'py, PyList>> {
            // Holds the GIL on purpose: see JsonStream::feed.
            let calls = self.inner.feed(chunk).map_err(|e| to_err(py, e))?;
            self.calls(py, calls)
        }

        fn close<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
            let calls = self.inner.close();
            self.calls(py, calls)
        }

        #[getter]
        fn closed(&self) -> bool {
            self.inner.is_closed()
        }

        #[getter]
        fn buffered_chars(&self) -> usize {
            self.inner.buffered_chars()
        }

        #[getter]
        fn emitted(&self) -> usize {
            self.inner.emitted()
        }
    }

    /// Provider streaming tool-call accumulator. Wrapped by
    /// `beacon_stream.ToolCallAccumulator`.
    #[pyclass(module = "beacon_stream._native")]
    struct ToolCallAccumulator {
        inner: beacon_core::provider_stream::ToolCallAccumulator,
    }

    fn completed_to_py<'py>(
        py: Python<'py>,
        calls: Vec<beacon_core::provider_stream::CompletedCall>,
    ) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        for call in calls {
            list.append(value_to_py(py, &call.into_value())?)?;
        }
        Ok(list)
    }

    #[pymethods]
    impl ToolCallAccumulator {
        #[new]
        #[pyo3(signature = (provider))]
        fn new(py: Python<'_>, provider: &str) -> PyResult<Self> {
            let inner =
                beacon_core::provider_stream::ToolCallAccumulator::for_provider(provider).map_err(|e| to_err(py, e))?;
            Ok(ToolCallAccumulator { inner })
        }

        /// Reads one provider event (a dict); returns the calls it completed.
        fn push<'py>(&mut self, py: Python<'py>, event: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
            // Holds the GIL on purpose: see JsonStream::feed.
            let event = beacon_pyconv::py_to_value(event, "", 0)?;
            let calls = self.inner.push(&event).map_err(|e| to_err(py, e))?;
            completed_to_py(py, calls)
        }

        fn finish<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
            let calls = self.inner.finish().map_err(|e| to_err(py, e))?;
            completed_to_py(py, calls)
        }

        fn partial<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
            let list = PyList::empty(py);
            for call in self.inner.partial() {
                list.append(value_to_py(py, &call.into_value())?)?;
            }
            Ok(list)
        }

        #[getter]
        fn provider(&self) -> &'static str {
            self.inner.provider().name()
        }

        #[getter]
        fn finished(&self) -> bool {
            self.inner.is_finished()
        }
    }
}
