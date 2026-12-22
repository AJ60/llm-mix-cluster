// =============================================================================
// Silica Cluster Android Standalone Offline Inference JNI Bridge
//
// Uses llama.cpp v1.1.1 non-deprecated C API (llama_batch_ext_* + llama_process)
// and explicit preference-ordered dynamic CPU backend loading (ARMv8.6/8.2 KleidiAI,
// skipping SVE2 armv9.0_1). Keeps llama_context and prefix KV cache resident across
// turns until explicitly released on memory pressure (TRIM_MEMORY_RUNNING_CRITICAL).
// =============================================================================

#include "ggml.h"
#include "ggml-backend.h"
#include "llama.h"

#include <jni.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

namespace {

std::mutex g_llama_mutex;
std::once_flag g_backend_init_once;
bool g_cpu_backend_loaded = false;
llama_model* g_model = nullptr;
llama_context* g_ctx = nullptr;
std::string g_loaded_path;
std::vector<llama_token> g_kv_tokens;
std::atomic<bool> g_cancel_requested{false};

bool ensure_best_android_cpu_backend(const std::string& lib_dir) {
    if (g_cpu_backend_loaded && ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_CPU) != nullptr) {
        return true;
    }
    static const char* kCpuOrder[] = {
        "libggml-cpu-android_armv8.6_1.so",
        "libggml-cpu-android_armv8.2_2.so",
        "libggml-cpu-android_armv8.2_1.so",
        "libggml-cpu-android_armv8.0_1.so",
    };
    if (!lib_dir.empty()) {
        for (const char* so_name : kCpuOrder) {
            const std::string full_path = lib_dir + "/" + so_name;
            if (::access(full_path.c_str(), R_OK) != 0) {
                continue;
            }
            ggml_backend_reg_t reg = ggml_backend_load(full_path.c_str());
            if (reg != nullptr) {
                g_cpu_backend_loaded = true;
                return true;
            }
        }
    }
    if (ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_CPU) != nullptr) {
        g_cpu_backend_loaded = true;
        return true;
    }
    return false;
}

void release_unlocked() {
    if (g_ctx != nullptr) {
        llama_free(g_ctx);
        g_ctx = nullptr;
    }
    if (g_model != nullptr) {
        llama_model_free(g_model);
        g_model = nullptr;
    }
    g_loaded_path.clear();
    g_kv_tokens.clear();
}

} // namespace

extern "C" JNIEXPORT jboolean JNICALL
Java_com_example_ui_silica_NativeStandaloneBridge_nativeLoadModel(
    JNIEnv* env,
    jobject /* thiz */,
    jstring jModelPath,
    jstring jNativeLibDir,
    jint nCtx,
    jint nThreads
) {
    if (jModelPath == nullptr) {
        return JNI_FALSE;
    }
    const char* raw_path = env->GetStringUTFChars(jModelPath, nullptr);
    const char* raw_lib_dir = jNativeLibDir != nullptr ? env->GetStringUTFChars(jNativeLibDir, nullptr) : "";
    std::string model_path(raw_path ? raw_path : "");
    std::string lib_dir(raw_lib_dir ? raw_lib_dir : "");
    if (raw_path != nullptr) env->ReleaseStringUTFChars(jModelPath, raw_path);
    if (jNativeLibDir != nullptr && raw_lib_dir != nullptr) env->ReleaseStringUTFChars(jNativeLibDir, raw_lib_dir);

    if (model_path.empty()) {
        return JNI_FALSE;
    }

    std::lock_guard<std::mutex> lock(g_llama_mutex);
    if (!ensure_best_android_cpu_backend(lib_dir)) {
        return JNI_FALSE;
    }
    std::call_once(g_backend_init_once, []() {
        llama_backend_init();
    });

    const int threads = std::max(1, static_cast<int>(nThreads));
    const int ctx_len = std::clamp(static_cast<int>(nCtx), 512, 32768);

    if (g_ctx != nullptr && g_model != nullptr && g_loaded_path == model_path) {
        llama_set_n_threads(g_ctx, threads, threads);
        return JNI_TRUE;
    }

    release_unlocked();

    llama_model_params mparams = llama_model_default_params();
    mparams.n_gpu_layers = 0;
    llama_model* model = llama_model_load_from_file(model_path.c_str(), mparams);
    if (model == nullptr) {
        return JNI_FALSE;
    }

    llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx = static_cast<uint32_t>(ctx_len);
    cparams.n_batch = static_cast<uint32_t>(std::min(512, ctx_len));
    cparams.n_ubatch = static_cast<uint32_t>(std::min(256, ctx_len));
    cparams.n_threads = threads;
    cparams.n_threads_batch = threads;

    llama_context* ctx = llama_init_from_model(model, cparams);
    if (ctx == nullptr) {
        llama_model_free(model);
        return JNI_FALSE;
    }

    g_model = model;
    g_ctx = ctx;
    g_loaded_path = std::move(model_path);
    g_kv_tokens.clear();
    return JNI_TRUE;
}

static jstring new_java_string_utf8(JNIEnv* env, const std::string& utf8) {
    if (utf8.empty()) {
        return env->NewStringUTF("");
    }
    const jsize len = static_cast<jsize>(utf8.size());
    jbyteArray bytes = env->NewByteArray(len);
    if (bytes == nullptr) {
        return env->NewStringUTF("");
    }
    env->SetByteArrayRegion(bytes, 0, len, reinterpret_cast<const jbyte*>(utf8.data()));
    jclass str_cls = env->FindClass("java/lang/String");
    jmethodID ctor = str_cls != nullptr
        ? env->GetMethodID(str_cls, "<init>", "([BLjava/lang/String;)V")
        : nullptr;
    jstring charset = env->NewStringUTF("UTF-8");
    jstring result = nullptr;
    if (str_cls != nullptr && ctor != nullptr && charset != nullptr) {
        result = static_cast<jstring>(env->NewObject(str_cls, ctor, bytes, charset));
    }
    if (charset != nullptr) env->DeleteLocalRef(charset);
    if (str_cls != nullptr) env->DeleteLocalRef(str_cls);
    env->DeleteLocalRef(bytes);
    if (env->ExceptionCheck()) {
        env->ExceptionClear();
        return env->NewStringUTF("");
    }
    return result != nullptr ? result : env->NewStringUTF("");
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_example_ui_silica_NativeStandaloneBridge_nativeGenerateStream(
    JNIEnv* env,
    jobject /* thiz */,
    jstring jPrompt,
    jint maxTokens,
    jobject callback
) {
    if (jPrompt == nullptr) {
        return env->NewStringUTF("");
    }
    const char* raw_prompt = env->GetStringUTFChars(jPrompt, nullptr);
    std::string prompt(raw_prompt ? raw_prompt : "");
    if (raw_prompt != nullptr) env->ReleaseStringUTFChars(jPrompt, raw_prompt);

    jmethodID on_token_method = nullptr;
    if (callback != nullptr) {
        jclass cb_cls = env->GetObjectClass(callback);
        if (cb_cls != nullptr) {
            on_token_method = env->GetMethodID(cb_cls, "onToken", "(Ljava/lang/String;)Z");
            env->DeleteLocalRef(cb_cls);
        }
    }

    std::lock_guard<std::mutex> lock(g_llama_mutex);
    g_cancel_requested.store(false, std::memory_order_release);
    if (g_model == nullptr || g_ctx == nullptr) {
        return env->NewStringUTF("");
    }

    const llama_vocab* vocab = llama_model_get_vocab(g_model);
    if (vocab == nullptr) {
        return env->NewStringUTF("");
    }

    const int n_ctx = static_cast<int>(llama_n_ctx(g_ctx));
    const int n_gen_budget = std::clamp(static_cast<int>(maxTokens), 1, std::max(1, n_ctx - 8));

    int32_t n_tok = -llama_tokenize(
        vocab,
        prompt.c_str(),
        static_cast<int32_t>(prompt.size()),
        nullptr,
        0,
        true,
        true
    );
    if (n_tok <= 0) {
        n_tok = 1;
    }
    std::vector<llama_token> prompt_tokens(static_cast<size_t>(n_tok));
    const int32_t actual = llama_tokenize(
        vocab,
        prompt.c_str(),
        static_cast<int32_t>(prompt.size()),
        prompt_tokens.data(),
        n_tok,
        true,
        true
    );
    if (actual <= 0) {
        return env->NewStringUTF("");
    }
    prompt_tokens.resize(static_cast<size_t>(actual));

    // Reuse KV cache prefix across turns; trim/reset if context headroom is tight.
    size_t common_prefix = 0;
    while (common_prefix < g_kv_tokens.size() &&
           common_prefix + 1 < prompt_tokens.size() &&
           g_kv_tokens[common_prefix] == prompt_tokens[common_prefix]) {
        ++common_prefix;
    }
    if (static_cast<int>(prompt_tokens.size()) + n_gen_budget >= n_ctx) {
        llama_memory_clear(llama_get_memory(g_ctx), false);
        g_kv_tokens.clear();
        common_prefix = 0;
    } else if (common_prefix < g_kv_tokens.size()) {
        llama_memory_seq_rm(llama_get_memory(g_ctx), 0, static_cast<llama_pos>(common_prefix), -1);
        g_kv_tokens.resize(common_prefix);
    }

    llama_batch_ext* batch = llama_batch_ext_init(g_ctx);
    if (batch == nullptr) {
        return env->NewStringUTF("");
    }

    const int n_batch_max = std::max(1, static_cast<int>(llama_n_batch(g_ctx)));
    size_t cursor = common_prefix;
    while (cursor < prompt_tokens.size()) {
        llama_batch_ext_clear(batch);
        const size_t chunk_end = std::min(prompt_tokens.size(), cursor + static_cast<size_t>(n_batch_max));
        int32_t last_idx = -1;
        const size_t kv_len_before_chunk = g_kv_tokens.size();
        for (size_t i = cursor; i < chunk_end; ++i) {
            const int32_t idx = llama_batch_ext_add_token(batch, 0, prompt_tokens[i]);
            if (idx >= 0) {
                last_idx = idx;
                g_kv_tokens.push_back(prompt_tokens[i]);
            }
        }
        if (chunk_end == prompt_tokens.size() && last_idx >= 0) {
            llama_batch_ext_set_output_logits(batch, last_idx, true);
        }
        if (llama_process(g_ctx, LLAMA_PROCESS_TYPE_DECODE, batch) != 0) {
            g_kv_tokens.resize(kv_len_before_chunk);
            llama_batch_ext_free(batch);
            return env->NewStringUTF("");
        }
        cursor = chunk_end;
    }

    auto sparams = llama_sampler_chain_default_params();
    llama_sampler* smpl = llama_sampler_chain_init(sparams);
    llama_sampler_chain_add(smpl, llama_sampler_init_top_k(40));
    llama_sampler_chain_add(smpl, llama_sampler_init_top_p(0.95f, 1));
    llama_sampler_chain_add(smpl, llama_sampler_init_temp(0.7f));
    llama_sampler_chain_add(smpl, llama_sampler_init_dist(LLAMA_DEFAULT_SEED));

    std::string generated;
    char piece_buf[256];
    for (int step = 0; step < n_gen_budget; ++step) {
        if (g_cancel_requested.load(std::memory_order_acquire)) {
            break;
        }
        if (static_cast<int>(g_kv_tokens.size()) >= n_ctx - 1) {
            break;
        }
        const llama_token tok = llama_sampler_sample(smpl, g_ctx, -1);
        if (llama_vocab_is_eog(vocab, tok)) {
            break;
        }
        const int32_t piece_len = llama_token_to_piece(vocab, tok, piece_buf, sizeof(piece_buf), 0, false);
        if (piece_len > 0) {
            std::string piece(piece_buf, static_cast<size_t>(std::min<int32_t>(piece_len, sizeof(piece_buf))));
            generated.append(piece);
            if (callback != nullptr && on_token_method != nullptr) {
                jstring jPiece = new_java_string_utf8(env, piece);
                jboolean keep_going = env->CallBooleanMethod(callback, on_token_method, jPiece);
                env->DeleteLocalRef(jPiece);
                if (env->ExceptionCheck()) {
                    env->ExceptionClear();
                    break;
                }
                if (keep_going == JNI_FALSE) {
                    break;
                }
            }
        }
        llama_batch_ext_clear(batch);
        const int32_t idx = llama_batch_ext_add_token(batch, 0, tok);
        if (idx < 0) {
            break;
        }
        llama_batch_ext_set_output_logits(batch, idx, true);
        if (llama_process(g_ctx, LLAMA_PROCESS_TYPE_DECODE, batch) != 0) {
            break;
        }
        g_kv_tokens.push_back(tok);
    }

    llama_sampler_free(smpl);
    llama_batch_ext_free(batch);
    return new_java_string_utf8(env, generated);
}

extern "C" JNIEXPORT void JNICALL
Java_com_example_ui_silica_NativeStandaloneBridge_nativeCancel(
    JNIEnv* /* env */,
    jobject /* thiz */
) {
    g_cancel_requested.store(true, std::memory_order_release);
}

extern "C" JNIEXPORT void JNICALL
Java_com_example_ui_silica_NativeStandaloneBridge_nativeRelease(
    JNIEnv* /* env */,
    jobject /* thiz */
) {
    g_cancel_requested.store(true, std::memory_order_release);
    std::lock_guard<std::mutex> lock(g_llama_mutex);
    release_unlocked();
}
