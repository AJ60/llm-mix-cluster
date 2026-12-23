#![no_main]

use libfuzzer_sys::fuzz_target;
use silica_core_fuzz::protocol_fuzz::{
    decode_v10_request, encode_v10_reply, encode_v10_request, inspect_v10_reply,
    WorkerHandshakeStatus,
};

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 {
        return;
    }
    let frame: &[u8; 32] = data[..32].try_into().unwrap();
    let secret = if data.len() > 32 {
        std::str::from_utf8(&data[32..data.len().min(128)]).unwrap_or("fuzz-secret")
    } else {
        "test-secret-do-not-use-in-production"
    };
    let nonce: [u8; 8] = data[..8].try_into().unwrap();

    // Fuzz arbitrary request and reply decoders (must never panic).
    let _ = decode_v10_request(secret, frame);
    let _ = inspect_v10_reply(secret, frame, &nonce);

    // Request round-trip + nonce tamper rejection.
    let encoded_req = encode_v10_request(secret, &nonce);
    let decoded_req = decode_v10_request(secret, &encoded_req);
    assert_eq!(decoded_req.map(|r| r.nonce), Some(nonce));
    let mut bad_nonce = nonce;
    bad_nonce[0] ^= 0xff;
    let mut bad_req = encoded_req;
    bad_req[4..12].copy_from_slice(&bad_nonce);
    assert!(decode_v10_request(secret, &bad_req).is_none());

    // Reply round-trip + nonce mismatch rejection.
    let status = match data[8] % 3 {
        0 => WorkerHandshakeStatus::Ready,
        1 => WorkerHandshakeStatus::Throttled,
        _ => WorkerHandshakeStatus::ShedLayers,
    };
    let cap = u32::from_le_bytes(data[9..13].try_into().unwrap());
    let cores = data[13];
    let flags = u16::from_le_bytes(data[14..16].try_into().unwrap());
    let reply = encode_v10_reply(secret, &nonce, cap, cores, flags, status);
    let (verdict, decoded_reply) = inspect_v10_reply(secret, &reply, &nonce);
    assert_eq!(verdict, "VERIFIED");
    assert!(decoded_reply.is_some());
    let (bad_verdict, bad_reply) = inspect_v10_reply(secret, &reply, &bad_nonce);
    assert_eq!(bad_verdict, "REJECTED_NONCE_MISMATCH");
    assert!(bad_reply.is_none());
});
