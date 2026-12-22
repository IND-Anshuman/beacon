//! repair_json: no panic; repair_json(valid JSON) has zero repairs and an equal value (2.2 safe-repair smoke: logged, never a crash). See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_repair(data));
