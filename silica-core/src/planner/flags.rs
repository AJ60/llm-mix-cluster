//! Strict stock `llama.cpp` CLI flag allowlist validator (zero hallucinated flags).

use std::collections::HashSet;

/// Strict stock `llama.cpp v1.0.0` CLI flag allowlist validator.
pub fn validate_stock_llama_cpp_flags(args: &[String]) -> Result<(), String> {
    let allowed: HashSet<&'static str> = [
        "-m",
        "--mmproj",
        "--host",
        "--port",
        "-c",
        "-ngl",
        "--tensor-split",
        "-sm",
        "--rpc",
        "--jinja",
        "-fa",
        "-ctk",
        "-ctv",
        "--kv-unified",
        "-nkvo",
        "--slot-save-path",
        "-ot",
        "--override-tensor",
        "-ncmoe",
        "--n-cpu-moe",
        "-t",
        "-b",
        "-ub",
        "--cont-batching",
        "--cache-reuse",
        "--cache-ram",
        "-cram",
        "-lm",
        "--load-mode",
        "-lzm",
        "--lazy-mode",
        "--moe-cache-mib",
        "--moe-cache-cpu-share",
        "-dev",
        "--spec-type",
        "--spec-draft-n-max",
        "--spec-draft-n-min",
        "--spec-draft-p-min",
        "--spec-ngram-simple-size-m",
        "--spec-ngram-mod-n-max",
        "--spec-ngram-mod-n-min",
        "--spec-ngram-mod-n-match",
        "-ngld",
        "--spec-draft-ngl",
        "-devd",
        "--spec-draft-device",
        "--model-draft",
        "--lora",
        "--lora-scaled",
        "--lookup-cache-static",
        "-no-kvu",
        "--no-kv-unified",
        "-np",
        "--parallel",
        "--models-dir",
        "--models-max",
        "-tb",
        "--threads-batch",
        "--reasoning-budget",
        "--no-reasoning-preserve",
    ]
    .into_iter()
    .collect();

    for arg in args {
        if arg.starts_with('-') && !allowed.contains(arg.as_str()) {
            return Err(format!(
                "Disallowed / non-stock llama.cpp v1.0.0 flag: {}",
                arg
            ));
        }
    }
    Ok(())
}
