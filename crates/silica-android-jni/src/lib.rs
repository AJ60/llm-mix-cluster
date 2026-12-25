//! Android JNI bridge (`libsilica_worker_jni.so`) exposing shared
//! `silica-protocol`, `silica-policy`, and constant-time auth checks.
//!
//! All JNI exports are panic-safe and never retain JVM heap buffers across calls.

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jdouble, jint, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use silica_policy::{android_safe_ram_cap_mb, clamp_safe_ram_percent};
use silica_protocol::{decode_v11_request, encode_v11_reply, WorkerHandshakeStatus};

fn status_from_jint(status: jint) -> WorkerHandshakeStatus {
    match status {
        1 => WorkerHandshakeStatus::Throttled,
        2 => WorkerHandshakeStatus::ShedLayers,
        _ => WorkerHandshakeStatus::Ready,
    }
}

/// Constant-time byte comparison for Bearer tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Shared worker-control Bearer authorization check matching
/// `WorkerControlHttpServer.isWorkerControlAuthorized`.
pub fn is_bearer_authorized(
    auth_header: Option<&str>,
    expected_token: Option<&str>,
    is_loopback_peer: bool,
    require_auth: bool,
) -> bool {
    let expected = expected_token.map(str::trim).filter(|s| !s.is_empty());
    let Some(expected) = expected else {
        return !require_auth && is_loopback_peer;
    };
    let Some(header) = auth_header.map(str::trim) else {
        return false;
    };
    if header.len() < 7 || !header[..7].eq_ignore_ascii_case("bearer ") {
        return false;
    }
    let presented = header[7..].trim();
    if presented.is_empty() {
        return false;
    }
    constant_time_eq(presented.as_bytes(), expected.as_bytes())
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeAbiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    1
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeClampSafeRamPercent(
    _env: JNIEnv,
    _class: JClass,
    percent: jint,
) -> jint {
    std::panic::catch_unwind(|| clamp_safe_ram_percent(percent.max(0) as u32) as jint).unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeAndroidSafeRamCapMb(
    _env: JNIEnv,
    _class: JClass,
    total_ram_mb: jdouble,
    available_ram_mb: jdouble,
    safe_ram_percent: jint,
) -> jdouble {
    std::panic::catch_unwind(|| {
        android_safe_ram_cap_mb(
            total_ram_mb,
            available_ram_mb,
            safe_ram_percent.max(0) as u32,
        )
    })
    .unwrap_or(0.0)
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeDecodeV11Request<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    secret: JString<'local>,
    frame: JByteArray<'local>,
) -> JByteArray<'local> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let empty = |env: &JNIEnv<'local>| env.byte_array_from_slice(&[]).unwrap_or_default();
        let Ok(secret_str) = env.get_string(&secret) else {
            return empty(&env);
        };
        let Ok(frame_bytes) = env.convert_byte_array(&frame) else {
            return empty(&env);
        };
        let Ok(frame_arr): Result<[u8; 32], _> = frame_bytes.try_into() else {
            return empty(&env);
        };
        let secret_rust: String = secret_str.into();
        let Some(req) = decode_v11_request(&secret_rust, &frame_arr) else {
            return empty(&env);
        };
        env.byte_array_from_slice(&req.nonce)
            .unwrap_or_else(|_| empty(&env))
    }))
    .unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeBuildV11Reply<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    secret: JString<'local>,
    nonce: JByteArray<'local>,
    cap_mb: jint,
    cores: jint,
    flags: jint,
    status: jint,
) -> JByteArray<'local> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let empty = |env: &JNIEnv<'local>| env.byte_array_from_slice(&[]).unwrap_or_default();
        let Ok(secret_str) = env.get_string(&secret) else {
            return empty(&env);
        };
        let Ok(nonce_bytes) = env.convert_byte_array(&nonce) else {
            return empty(&env);
        };
        if nonce_bytes.len() != 8 {
            return empty(&env);
        }
        let mut nonce_arr = [0u8; 8];
        nonce_arr.copy_from_slice(&nonce_bytes);
        let secret_rust: String = secret_str.into();
        let reply = encode_v11_reply(
            &secret_rust,
            &nonce_arr,
            cap_mb.max(0) as u32,
            cores.clamp(0, u8::MAX as jint) as u8,
            flags as u16,
            status_from_jint(status),
        );
        env.byte_array_from_slice(&reply)
            .unwrap_or_else(|_| empty(&env))
    }))
    .unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_com_example_service_rpc_RustWorkerBridge_nativeIsBearerAuthorized(
    mut env: JNIEnv,
    _class: JClass,
    auth_header: JString,
    expected_token: JString,
    is_loopback_peer: jboolean,
    require_auth: jboolean,
) -> jboolean {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let header_opt = if auth_header.is_null() {
            None
        } else {
            env.get_string(&auth_header).ok().map(String::from)
        };
        let expected_opt = if expected_token.is_null() {
            None
        } else {
            env.get_string(&expected_token).ok().map(String::from)
        };
        let ok = is_bearer_authorized(
            header_opt.as_deref(),
            expected_opt.as_deref(),
            is_loopback_peer == JNI_TRUE,
            require_auth == JNI_TRUE,
        );
        if ok {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    }))
    .unwrap_or(JNI_FALSE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_auth_enforces_constant_time_and_fail_closed() {
        assert!(!is_bearer_authorized(None, None, true, true));
        assert!(is_bearer_authorized(None, None, true, false));
        assert!(!is_bearer_authorized(None, None, false, false));
        assert!(is_bearer_authorized(
            Some("Bearer sil_wctl_abc"),
            Some("sil_wctl_abc"),
            false,
            true
        ));
        assert!(is_bearer_authorized(
            Some("bearer  sil_wctl_abc "),
            Some("sil_wctl_abc"),
            true,
            true
        ));
        assert!(!is_bearer_authorized(
            Some("Bearer sil_wctl_abd"),
            Some("sil_wctl_abc"),
            true,
            true
        ));
        assert!(!is_bearer_authorized(
            Some("Basic sil_wctl_abc"),
            Some("sil_wctl_abc"),
            true,
            true
        ));
    }

    #[test]
    fn v11_roundtrip_matches_shared_protocol_crate() {
        let secret = "test-cluster-secret";
        let nonce = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let req = silica_protocol::encode_v11_request(secret, &nonce);
        let decoded = decode_v11_request(secret, &req).expect("valid v11 request");
        assert_eq!(decoded.nonce, nonce);
        let reply = encode_v11_reply(
            secret,
            &decoded.nonce,
            1800,
            4,
            silica_protocol::FLAG_PLATFORM_ANDROID as u16,
            WorkerHandshakeStatus::Ready,
        );
        let parsed =
            silica_protocol::verify_v11_reply(secret, &reply, &nonce).expect("valid v11 reply");
        assert_eq!(parsed.safe_cap_mb, 1800);
        assert_eq!(parsed.big_cores, 4);
    }
}
