//! repair contract: repairing the repaired text is a no-op (idempotent) and, when
//! the input needed no repair, the value is strict JSON (every change is listed).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_repair_contract(data));
