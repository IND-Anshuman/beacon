//! Conversions that only `llm-beacon` needs (hashing and template values). The
//! shared ones live in `beacon-pyconv`. Only compiled with the `python`
//! feature.

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};

use beacon_core::hash::CanonicalHasher;
use beacon_pyconv::{MAX_DEPTH, child, depth_error, int_decimal, location, type_name};

/// Feeds the canonical encoding of a Python value into `h`.
pub fn hash_py(obj: &Bound<'_, PyAny>, h: &mut CanonicalHasher, path: &str, depth: usize) -> PyResult<()> {
    if depth > MAX_DEPTH {
        return Err(depth_error(path));
    }
    if obj.is_none() {
        h.null();
    } else if let Ok(b) = obj.cast::<PyBool>() {
        h.boolean(b.is_true());
    } else if obj.is_instance_of::<PyInt>() {
        match int_decimal(obj)? {
            Some(i) => h.int(i),
            None => h.int_decimal(obj.str()?.to_str()?),
        }
    } else if let Ok(f) = obj.cast::<PyFloat>() {
        h.float(f.value());
    } else if let Ok(s) = obj.cast::<PyString>() {
        h.string(s.to_str()?);
    } else if let Ok(b) = obj.cast::<PyBytes>() {
        h.bytes(b.as_bytes());
    } else if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        let items: Vec<Bound<'_, PyAny>> = obj.try_iter()?.collect::<PyResult<_>>()?;
        h.begin_list(items.len());
        for (i, item) in items.iter().enumerate() {
            hash_py(item, h, &child(path, &i.to_string()), depth + 1)?;
        }
    } else if let Ok(d) = obj.cast::<PyDict>() {
        let mut entries: Vec<(String, Bound<'_, PyAny>)> = Vec::with_capacity(d.len());
        for (k, v) in d.iter() {
            let Ok(key) = k.cast::<PyString>() else {
                return Err(PyTypeError::new_err(format!(
                    "dict keys must be str, got {} at {}",
                    type_name(&k),
                    location(path)
                )));
            };
            entries.push((key.to_str()?.to_string(), v));
        }
        entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        h.begin_map(entries.len());
        for (k, v) in &entries {
            h.string(k);
            hash_py(v, h, &child(path, k), depth + 1)?;
        }
    } else {
        return Err(PyTypeError::new_err(format!(
            "cannot hash type '{}' at {}; expected None, bool, int, float, str, bytes, list, tuple or dict",
            type_name(obj),
            location(path)
        )));
    }
    Ok(())
}

/// Stringifies a template variable value.
pub fn template_value(name: &str, obj: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(s.to_str()?.to_string());
    }
    if obj.is_instance_of::<PyBool>() || obj.is_instance_of::<PyInt>() || obj.is_instance_of::<PyFloat>() {
        return Ok(obj.str()?.to_str()?.to_string());
    }
    Err(PyTypeError::new_err(format!(
        "template variable '{name}' has unsupported type '{}'; pass str, int, float or bool \
         (serialize other values explicitly, e.g. with json.dumps)",
        type_name(obj)
    )))
}
