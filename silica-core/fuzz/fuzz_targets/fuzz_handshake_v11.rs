#![no_main]

use libfuzzer_sys::fuzz_target;
use silica_core_fuzz::protocol_fuzz::{
    decode_v11_request, encode_v11_request,
};

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 {
        return;
    }
    let frame: &[u8; 32] = data[..32].try_into().unwrap();

    // Fuzz decode_v11_request with a random secret.
    // The HMAC check should reject invalid frames without panicking.
    let _ = decode_v11_request("test-secret-do-not-use-in-production", frame);

    // Round-trip: encode a request with a random nonce, then decode it.
    // This should always succeed (decode of a valid encoding).
    let nonce_bytes: [u8; 8] = data[..8].try_into().unwrap_or([0u8; 8]);
    let encoded = encode_v11_request("test-secret-do-not-use-in-production", &nonce_bytes);
    let decoded = decode_v11_request("test-secret-do-not-use-in-production", &encoded);
    assert!(decoded.is_some(), "round-trip decode of valid v11 request failed");
});
