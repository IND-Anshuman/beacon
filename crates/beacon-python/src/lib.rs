//! PyO3 bindings for beacon.
//!
//! The pure-Rust core lives in the `beacon-core` crate and never touches
//! Python. The PyO3 module `beacon._beacon_native` (behind the default
//! `python` feature) converts arguments, calls the core, and maps errors to
//! the exception classes defined in `beacon/errors.py`.

#[cfg(feature = "python")]
mod convert;

#[cfg(feature = "python")]
#[pyo3::pymodule]
mod _beacon_native {
    use pyo3::prelude::*;
    use pyo3::types::{PyDict, PyList, PyString, PyTuple};

    use crate::convert::{
        errors_to_py, hash_py, py_to_value, schema_validation_err, template_value, to_py_err, value_to_py,
    };
    use beacon_core::extract_json::{Kind, Select};
    use beacon_core::hash::{CanonicalHasher, check_length};
    use beacon_core::normalize::{Form, Options};
    use beacon_core::parse_tool_call::ToolCall;
    use beacon_core::redact::Spec;
    use beacon_core::retry::{self, Policy};
    use beacon_core::template::Escape;
    use beacon_core::value::Value;

    #[pymodule_export]
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// The Unicode version of the normalization tables, as "major.minor.patch".
    #[pyfunction]
    fn unicode_version() -> String {
        let (a, b, c) = beacon_core::unicode_version();
        format!("{a}.{b}.{c}")
    }

    #[pyfunction]
    #[pyo3(signature = (source, variables, escape, strict))]
    fn template(
        py: Python<'_>,
        source: &str,
        variables: &Bound<'_, PyDict>,
        escape: &str,
        strict: bool,
    ) -> PyResult<String> {
        let escape = Escape::parse(escape).map_err(|e| to_py_err(py, e))?;
        let mut vars = Vec::with_capacity(variables.len());
        for (k, v) in variables.iter() {
            let name = k.cast::<PyString>()?.to_str()?.to_string();
            let value = template_value(&name, &v)?;
            vars.push((name, value));
        }
        beacon_core::template::render(source, &vars, escape, strict).map_err(|e| to_py_err(py, e))
    }

    #[pyfunction]
    fn template_variables(py: Python<'_>, source: &str) -> PyResult<Vec<String>> {
        beacon_core::template::variables(source).map_err(|e| to_py_err(py, e))
    }

    #[pyfunction]
    #[pyo3(signature = (text, select, kind, required))]
    fn extract_json<'py>(
        py: Python<'py>,
        text: &str,
        select: &str,
        kind: &str,
        required: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let select = Select::parse(select).map_err(|e| to_py_err(py, e))?;
        let kind = Kind::parse(kind).map_err(|e| to_py_err(py, e))?;
        let found = if required {
            Some(beacon_core::extract_json::extract_required(text, select, kind).map_err(|e| to_py_err(py, e))?)
        } else {
            beacon_core::extract_json::extract(text, select, kind).map_err(|e| to_py_err(py, e))?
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
        let select = Select::parse(select).map_err(|e| to_py_err(py, e))?;
        let kind = Kind::parse(kind).map_err(|e| to_py_err(py, e))?;
        let e = beacon_core::extract_json::extract_required(text, select, kind).map_err(|e| to_py_err(py, e))?;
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
        let call = beacon_core::parse_tool_call::parse_one(text).map_err(|e| to_py_err(py, e))?;
        call_to_py(py, call, include_format)
    }

    #[pyfunction]
    #[pyo3(signature = (text, include_format))]
    fn parse_tool_calls<'py>(py: Python<'py>, text: &str, include_format: bool) -> PyResult<Bound<'py, PyList>> {
        let calls = beacon_core::parse_tool_call::parse_all(text).map_err(|e| to_py_err(py, e))?;
        let list = PyList::empty(py);
        for call in calls {
            list.append(call_to_py(py, call, include_format)?)?;
        }
        Ok(list)
    }

    #[pyfunction]
    fn repair_json<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyDict>> {
        let out = beacon_core::repair::repair(text).map_err(|e| to_py_err(py, e))?;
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

    /// Internal: canonical JSON text of a value, using the same serializer the
    /// wasm bindings use. Exposed for the cross-language parity tests; not part
    /// of the public `beacon` API.
    #[pyfunction]
    fn to_canonical_json(value: &Bound<'_, PyAny>) -> PyResult<String> {
        Ok(py_to_value(value, "", 0)?.to_json())
    }

    #[pyfunction]
    fn parse_partial<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyDict>> {
        let out = beacon_core::partial::parse_partial(text);
        let d = PyDict::new(py);
        d.set_item("value", value_to_py(py, &out.value)?)?;
        d.set_item("complete", out.complete)?;
        d.set_item("consumed", out.consumed)?;
        Ok(d)
    }

    #[pyfunction]
    fn extract_citations<'py>(py: Python<'py>, text: &str, kinds: Vec<String>) -> PyResult<Bound<'py, PyList>> {
        let kind_refs: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let cits = beacon_core::citations::extract(text, &kind_refs).map_err(|e| to_py_err(py, e))?;
        let list = PyList::empty(py);
        for c in cits {
            let d = PyDict::new(py);
            d.set_item("kind", c.kind)?;
            d.set_item("ref", c.reference)?;
            d.set_item("start", c.start)?;
            d.set_item("end", c.end)?;
            d.set_item("text", c.text)?;
            list.append(d)?;
        }
        Ok(list)
    }

    fn findings_to_py<'py>(
        py: Python<'py>,
        findings: &[beacon_core::injection::Finding],
    ) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        for f in findings {
            let d = PyDict::new(py);
            d.set_item("label", f.label)?;
            d.set_item("severity", f.severity)?;
            d.set_item("start", f.start)?;
            d.set_item("end", f.end)?;
            d.set_item("text", &f.text)?;
            d.set_item("path", &f.path)?;
            list.append(d)?;
        }
        Ok(list)
    }

    #[pyfunction]
    #[pyo3(signature = (text, policy))]
    fn detect_injection<'py>(py: Python<'py>, text: &str, policy: &str) -> PyResult<Bound<'py, PyList>> {
        let findings = beacon_core::injection::detect(text, policy).map_err(|e| to_py_err(py, e))?;
        findings_to_py(py, &findings)
    }

    #[pyfunction]
    #[pyo3(signature = (arguments, policy))]
    fn scan_arguments<'py>(
        py: Python<'py>,
        arguments: &Bound<'_, PyAny>,
        policy: &str,
    ) -> PyResult<Bound<'py, PyList>> {
        let value = py_to_value(arguments, "", 0)?;
        let findings = beacon_core::injection::scan_arguments(&value, policy).map_err(|e| to_py_err(py, e))?;
        findings_to_py(py, &findings)
    }

    fn run_validation(
        py: Python<'_>,
        instance: &Bound<'_, PyAny>,
        schema: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<beacon_core::validate_schema::ValidationError>> {
        let instance = py_to_value(instance, "", 0)?;
        let schema = py_to_value(schema, "", 0)?;
        beacon_core::validate_schema::validate(&instance, &schema).map_err(|e| to_py_err(py, e))
    }

    #[pyfunction]
    fn validate_schema(py: Python<'_>, instance: &Bound<'_, PyAny>, schema: &Bound<'_, PyAny>) -> PyResult<()> {
        let errors = run_validation(py, instance, schema)?;
        if errors.is_empty() { Ok(()) } else { Err(schema_validation_err(py, &errors)) }
    }

    #[pyfunction]
    fn schema_errors<'py>(
        py: Python<'py>,
        instance: &Bound<'_, PyAny>,
        schema: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let errors = run_validation(py, instance, schema)?;
        errors_to_py(py, &errors)
    }

    #[pyfunction]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (text, form, strip_accents, lowercase, remove_control, remove_zero_width, collapse_whitespace, preserve_newlines, strip))]
    fn normalize(
        py: Python<'_>,
        text: &str,
        form: Option<&str>,
        strip_accents: bool,
        lowercase: bool,
        remove_control: bool,
        remove_zero_width: bool,
        collapse_whitespace: bool,
        preserve_newlines: bool,
        strip: bool,
    ) -> PyResult<String> {
        let form = form.map(Form::parse).transpose().map_err(|e| to_py_err(py, e))?;
        let opts = Options {
            form,
            strip_accents,
            lowercase,
            remove_control,
            remove_zero_width,
            collapse_whitespace,
            preserve_newlines,
            strip,
        };
        Ok(beacon_core::normalize::normalize(text, &opts))
    }

    #[pyfunction]
    #[pyo3(signature = (value, length))]
    fn hash_content(py: Python<'_>, value: &Bound<'_, PyAny>, length: usize) -> PyResult<String> {
        let length = check_length(length).map_err(|e| to_py_err(py, e))?;
        let mut h = CanonicalHasher::new();
        hash_py(value, &mut h, "", 0)?;
        Ok(h.finish(length))
    }

    fn spec_labels(py: Python<'_>, policy: &str, exclude: &[String]) -> PyResult<Vec<&'static str>> {
        let labels = beacon_core::redact::policy_labels(policy).map_err(|e| to_py_err(py, e))?;
        for x in exclude {
            if !beacon_core::redact::BUILTIN_LABELS.contains(&x.as_str()) {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "unknown label in exclude: '{x}'; built-in labels are {}",
                    beacon_core::redact::BUILTIN_LABELS.join(", ")
                )));
            }
        }
        Ok(labels.iter().copied().filter(|l| !exclude.iter().any(|x| x == l)).collect())
    }

    #[pyfunction]
    #[pyo3(signature = (text, policy, exclude, patterns, terms, replacement))]
    fn redact(
        py: Python<'_>,
        text: &str,
        policy: &str,
        exclude: Vec<String>,
        patterns: Vec<(String, String)>,
        terms: Vec<(String, Vec<String>)>,
        replacement: &str,
    ) -> PyResult<String> {
        let spec = Spec { labels: spec_labels(py, policy, &exclude)?, custom: &patterns, terms: &terms };
        beacon_core::redact::redact(text, &spec, replacement).map_err(|e| to_py_err(py, e))
    }

    #[pyfunction]
    #[pyo3(signature = (text, policy, exclude, patterns, terms))]
    fn detect_pii<'py>(
        py: Python<'py>,
        text: &str,
        policy: &str,
        exclude: Vec<String>,
        patterns: Vec<(String, String)>,
        terms: Vec<(String, Vec<String>)>,
    ) -> PyResult<Bound<'py, PyList>> {
        let spec = Spec { labels: spec_labels(py, policy, &exclude)?, custom: &patterns, terms: &terms };
        let findings = beacon_core::redact::detect(text, &spec).map_err(|e| to_py_err(py, e))?;
        let list = PyList::empty(py);
        for f in findings {
            let d = PyDict::new(py);
            d.set_item("label", f.label)?;
            d.set_item("start", f.start)?;
            d.set_item("end", f.end)?;
            d.set_item("text", f.text)?;
            list.append(d)?;
        }
        Ok(list)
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
    /// `beacon.StreamParser`.
    #[pyclass(module = "beacon._beacon_native")]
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
            let u = self.inner.feed(chunk).map_err(|e| to_py_err(py, e))?;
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

    /// Streaming redaction. Wrapped by `beacon.StreamRedactor`.
    #[pyclass(module = "beacon._beacon_native")]
    struct RedactStream {
        inner: beacon_core::stream::RedactStream,
    }

    #[pymethods]
    impl RedactStream {
        #[new]
        #[pyo3(signature = (policy, exclude, patterns, terms, replacement, max_secret_len))]
        fn new(
            py: Python<'_>,
            policy: &str,
            exclude: Vec<String>,
            patterns: Vec<(String, String)>,
            terms: Vec<(String, Vec<String>)>,
            replacement: &str,
            max_secret_len: usize,
        ) -> PyResult<Self> {
            let spec = Spec { labels: spec_labels(py, policy, &exclude)?, custom: &patterns, terms: &terms };
            let inner = beacon_core::stream::RedactStream::new(&spec, replacement, max_secret_len)
                .map_err(|e| to_py_err(py, e))?;
            Ok(RedactStream { inner })
        }

        fn feed(&mut self, py: Python<'_>, chunk: &str) -> PyResult<String> {
            self.inner.feed(chunk).map_err(|e| to_py_err(py, e))
        }

        fn close(&mut self) -> String {
            self.inner.close()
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
        fn finalized_chars(&self) -> usize {
            self.inner.finalized_chars()
        }
    }

    /// Streaming tool-call detection. Wrapped by `beacon.StreamToolCalls`.
    #[pyclass(module = "beacon._beacon_native")]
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
            let calls = self.inner.feed(chunk).map_err(|e| to_py_err(py, e))?;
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

    fn policy(
        max_attempts: u32,
        base_delay_ms: u64,
        max_delay_ms: u64,
        jitter_percent: u32,
        jitter_key: String,
    ) -> Policy {
        Policy { max_attempts, base_delay_ms, max_delay_ms, jitter_percent, jitter_key }
    }

    /// Returns `(retry, reason, delay_ms, attempt)`.
    #[pyfunction]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (type_names, status, retry_after, retry_after_ms, attempt, max_attempts, base_delay_ms, max_delay_ms, jitter_percent, jitter_key))]
    fn retry_classify(
        py: Python<'_>,
        type_names: Vec<String>,
        status: Option<i64>,
        retry_after: Option<String>,
        retry_after_ms: Option<String>,
        attempt: u32,
        max_attempts: u32,
        base_delay_ms: u64,
        max_delay_ms: u64,
        jitter_percent: u32,
        jitter_key: String,
    ) -> PyResult<(bool, &'static str, u64, u32)> {
        let status = status.and_then(|s| u16::try_from(s).ok()).filter(|s| (100..=599).contains(s));
        let reason = retry::classify_reason(&type_names, status);
        let after = retry::parse_retry_after(retry_after.as_deref(), retry_after_ms.as_deref());
        let p = policy(max_attempts, base_delay_ms, max_delay_ms, jitter_percent, jitter_key);
        let d = retry::decide(reason, attempt, after, &p).map_err(|e| to_py_err(py, e))?;
        Ok((d.retry, d.reason.as_str(), d.delay_ms, d.attempt))
    }

    #[pyfunction]
    #[pyo3(signature = (attempt, max_attempts, base_delay_ms, max_delay_ms, jitter_percent, jitter_key))]
    fn retry_backoff_ms(
        py: Python<'_>,
        attempt: u32,
        max_attempts: u32,
        base_delay_ms: u64,
        max_delay_ms: u64,
        jitter_percent: u32,
        jitter_key: String,
    ) -> PyResult<u64> {
        let p = policy(max_attempts, base_delay_ms, max_delay_ms, jitter_percent, jitter_key);
        p.check().map_err(|e| to_py_err(py, e))?;
        if attempt == 0 {
            return Err(pyo3::exceptions::PyValueError::new_err("attempt must be at least 1"));
        }
        Ok(retry::backoff_ms(attempt, &p))
    }
}
