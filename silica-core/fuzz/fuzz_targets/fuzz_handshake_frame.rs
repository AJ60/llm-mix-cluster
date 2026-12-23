#![no_main]

use libfuzzer_sys::fuzz_target;
use silica_core_fuzz::protocol_fuzz::decode_handshake_frame;

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 {
        return;
    }
    let frame: &[u8; 32] = data[..32].try_into().unwrap();

    // Fuzz decode_handshake_frame with random 32-byte frames.
    // The decoder should reject invalid frames without panicking.
    let _result = decode_handshake_frame(frame);
});
