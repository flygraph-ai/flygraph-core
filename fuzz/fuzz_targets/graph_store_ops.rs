#![no_main]

use flygraph_fuzzer::{decode_sequence, run_sequence};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(sequence) = decode_sequence(data)
        && let Err(problem) = run_sequence(&sequence, false)
    {
        panic!("{problem}");
    }
});
