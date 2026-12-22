//! PyO3 bindings for beacon.
//!
//! The pure-Rust core lives in the `beacon-core` crate and never touches
//! Python. The PyO3 module `beacon._beacon_native` (behind the default
//! `python` feature) converts arguments, calls the core, and maps errors to
//! the exception classes defined in `beacon/errors.py`. The engine (JSON,
//! tool calls, streams) is not bound here: `llm-beacon` imports it from the
//! `beacon-stream` package.

#[cfg(feature = "python")]
mod convert;

#[cfg(feature = "python")]
#[pyo3::pymodule]
mod _beacon_native {
    use pyo3::prelude::*;
    use pyo3::types::{PyDict, PyList, PyString};

    use crate::convert::{hash_py, template_value};
    use beacon_core::hash::{CanonicalHasher, check_length};
    use beacon_core::normalize::{Form, Options};
    use beacon_core::redact::Spec;
    use beacon_core::retry::{self, Policy};
    use beacon_core::template::Escape;
    use beacon_pyconv::{errors_to_py, py_to_value, schema_validation_err};

    /// The module whose exception classes the core errors map onto.
    const ERRORS_MODULE: &str = "beacon.errors";

    fn to_err(py: Python<'_>, err: beacon_core::error::BlockError) -> PyErr {
        beacon_pyconv::to_py_err(py, err, ERRORS_MODULE)
    }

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
        let escape = Escape::parse(escape).map_err(|e| to_err(py, e))?;
        let mut vars = Vec::with_capacity(variables.len());
        for (k, v) in variables.iter() {
            let name = k.cast::<PyString>()?.to_str()?.to_string();
            let value = template_value(&name, &v)?;
            vars.push((name, value));
        }
        py.detach(|| beacon_core::template::render(source, &vars, escape, strict)).map_err(|e| to_err(py, e))
    }

    #[pyfunction]
    fn template_variables(py: Python<'_>, source: &str) -> PyResult<Vec<String>> {
        beacon_core::template::variables(source).map_err(|e| to_err(py, e))
    }

    /// Internal: canonical JSON text of a value, using the same serializer the
    /// wasm bindings use. Exposed for the cross-language parity tests; not part
    /// of the public `beacon` API.
    #[pyfunction]
    fn to_canonical_json(value: &Bound<'_, PyAny>) -> PyResult<String> {
        Ok(py_to_value(value, "", 0)?.to_json())
    }

    #[pyfunction]
    fn extract_citations<'py>(py: Python<'py>, text: &str, kinds: Vec<String>) -> PyResult<Bound<'py, PyList>> {
        let kind_refs: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let cits = py.detach(|| beacon_core::citations::extract(text, &kind_refs)).map_err(|e| to_err(py, e))?;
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
        let findings = py.detach(|| beacon_core::injection::detect(text, policy)).map_err(|e| to_err(py, e))?;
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
        let findings =
            py.detach(|| beacon_core::injection::scan_arguments(&value, policy)).map_err(|e| to_err(py, e))?;
        findings_to_py(py, &findings)
    }

    /// A schema checked once: keyword tree walked and regexes compiled at
    /// construction, then reused by every validation.
    #[pyclass(frozen, name = "CompiledSchema", module = "beacon._beacon_native")]
    struct CompiledSchema {
        inner: beacon_core::validate_schema::CompiledSchema,
    }

    fn schema_options(
        py: Python<'_>,
        dialect: &str,
        assert_formats: bool,
    ) -> PyResult<beacon_core::validate_schema::Options> {
        let dialect = beacon_core::validate_schema::Dialect::parse(dialect).map_err(|e| to_err(py, e))?;
        Ok(beacon_core::validate_schema::Options { dialect, assert_formats })
    }

    #[pymethods]
    impl CompiledSchema {
        #[new]
        #[pyo3(signature = (schema, dialect = "beacon", assert_formats = false))]
        fn new(py: Python<'_>, schema: &Bound<'_, PyAny>, dialect: &str, assert_formats: bool) -> PyResult<Self> {
            let options = schema_options(py, dialect, assert_formats)?;
            let schema = py_to_value(schema, "", 0)?;
            let inner = beacon_core::validate_schema::CompiledSchema::with_options(schema, options)
                .map_err(|e| to_err(py, e))?;
            Ok(Self { inner })
        }
    }

    /// A `CompiledSchema` carries its own options; `dialect`/`assert_formats`
    /// apply to a plain schema value.
    fn run_validation(
        py: Python<'_>,
        instance: &Bound<'_, PyAny>,
        schema: &Bound<'_, PyAny>,
        dialect: &str,
        assert_formats: bool,
    ) -> PyResult<Vec<beacon_core::validate_schema::ValidationError>> {
        let options = schema_options(py, dialect, assert_formats)?;
        let instance = py_to_value(instance, "", 0)?;
        if let Ok(compiled) = schema.cast::<CompiledSchema>() {
            let inner = &compiled.get().inner;
            return py.detach(|| inner.validate(&instance)).map_err(|e| to_err(py, e));
        }
        let schema = py_to_value(schema, "", 0)?;
        py.detach(|| beacon_core::validate_schema::validate_with(&instance, &schema, options))
            .map_err(|e| to_err(py, e))
    }

    #[pyfunction]
    #[pyo3(signature = (instance, schema, dialect = "beacon", assert_formats = false))]
    fn validate_schema(
        py: Python<'_>,
        instance: &Bound<'_, PyAny>,
        schema: &Bound<'_, PyAny>,
        dialect: &str,
        assert_formats: bool,
    ) -> PyResult<()> {
        let errors = run_validation(py, instance, schema, dialect, assert_formats)?;
        if errors.is_empty() { Ok(()) } else { Err(schema_validation_err(py, &errors, ERRORS_MODULE)) }
    }

    #[pyfunction]
    #[pyo3(signature = (instance, schema, dialect = "beacon", assert_formats = false))]
    fn schema_errors<'py>(
        py: Python<'py>,
        instance: &Bound<'_, PyAny>,
        schema: &Bound<'_, PyAny>,
        dialect: &str,
        assert_formats: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let errors = run_validation(py, instance, schema, dialect, assert_formats)?;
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
        let form = form.map(Form::parse).transpose().map_err(|e| to_err(py, e))?;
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
        Ok(py.detach(|| beacon_core::normalize::normalize(text, &opts)))
    }

    #[pyfunction]
    #[pyo3(signature = (value, length))]
    fn hash_content(py: Python<'_>, value: &Bound<'_, PyAny>, length: usize) -> PyResult<String> {
        let length = check_length(length).map_err(|e| to_err(py, e))?;
        let mut h = CanonicalHasher::new();
        hash_py(value, &mut h, "", 0)?;
        Ok(h.finish(length))
    }

    fn spec_labels(py: Python<'_>, policy: &str, exclude: &[String]) -> PyResult<Vec<&'static str>> {
        let labels = beacon_core::redact::policy_labels(policy).map_err(|e| to_err(py, e))?;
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
        py.detach(|| beacon_core::redact::redact(text, &spec, replacement)).map_err(|e| to_err(py, e))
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
        let findings = py.detach(|| beacon_core::redact::detect(text, &spec)).map_err(|e| to_err(py, e))?;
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
                .map_err(|e| to_err(py, e))?;
            Ok(RedactStream { inner })
        }

        fn feed(&mut self, py: Python<'_>, chunk: &str) -> PyResult<String> {
            // Holds the GIL on purpose: `feed` borrows `self` mutably, so detaching
            // would make concurrent feeds on one object raise "Already borrowed".
            self.inner.feed(chunk).map_err(|e| to_err(py, e))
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
        let d = retry::decide(reason, attempt, after, &p).map_err(|e| to_err(py, e))?;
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
        p.check().map_err(|e| to_err(py, e))?;
        if attempt == 0 {
            return Err(pyo3::exceptions::PyValueError::new_err("attempt must be at least 1"));
        }
        Ok(retry::backoff_ms(attempt, &p))
    }
}
