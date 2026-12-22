//! validate / CompiledSchema::validate: no panic; both paths agree. See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_validate_schema(data));
