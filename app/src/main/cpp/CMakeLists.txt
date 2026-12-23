cmake_minimum_required(VERSION 3.22.1)
project(silica_rpc_server LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Per-variant ARMv8.x/DOTPROD/I8MM/KleidiAI dispatch is compiled by ggml-cpu when GGML_CPU_ALL_VARIANTS=ON.
if(ANDROID_ABI STREQUAL "arm64-v8a" OR CMAKE_SYSTEM_PROCESSOR MATCHES "aarch64|arm64")
    add_compile_options(-O3 -fno-finite-math-only -funroll-loops)
else()
    add_compile_options(-O3)
endif()

add_compile_options(-fexceptions)
add_link_options(-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384)
if(DEFINED CMAKE_LIBRARY_OUTPUT_DIRECTORY)
    set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_LIBRARY_OUTPUT_DIRECTORY}")
endif()

option(SILICA_WITH_GGML "Vendor llama.cpp v1.1.1 ggml RPC/Vulkan backends" ON)
option(SILICA_WITH_VULKAN "Enable ggml Vulkan backend (implies SILICA_WITH_GGML)" OFF)
option(SILICA_WITH_OPENCL "Enable ggml OpenCL Adreno backend (implies SILICA_WITH_GGML)" OFF)
option(SILICA_WITH_CUDA "Enable ggml CUDA backend (implies SILICA_WITH_GGML, requires NDK CUDA toolchain)" OFF)
set(SILICA_GGML_LIBS "")
if(SILICA_WITH_GGML)
    include(FetchContent)
    set(FETCHCONTENT_UPDATES_DISCONNECTED ON CACHE BOOL "Skip FetchContent git updates once pinned tags are populated" FORCE)
    if(NOT FETCHCONTENT_SOURCE_DIR_SPIRV_HEADERS AND DEFINED ENV{FETCHCONTENT_SOURCE_DIR_SPIRV_HEADERS} AND NOT "$ENV{FETCHCONTENT_SOURCE_DIR_SPIRV_HEADERS}" STREQUAL "")
        file(TO_CMAKE_PATH "$ENV{FETCHCONTENT_SOURCE_DIR_SPIRV_HEADERS}" _silica_spirv_override)
        set(FETCHCONTENT_SOURCE_DIR_SPIRV_HEADERS "${_silica_spirv_override}" CACHE PATH "" FORCE)
    endif()
    if(NOT FETCHCONTENT_SOURCE_DIR_LLAMA_CPP AND DEFINED ENV{FETCHCONTENT_SOURCE_DIR_LLAMA_CPP} AND NOT "$ENV{FETCHCONTENT_SOURCE_DIR_LLAMA_CPP}" STREQUAL "")
        file(TO_CMAKE_PATH "$ENV{FETCHCONTENT_SOURCE_DIR_LLAMA_CPP}" _silica_llama_override)
        set(FETCHCONTENT_SOURCE_DIR_LLAMA_CPP "${_silica_llama_override}" CACHE PATH "" FORCE)
    endif()
    set(BUILD_SHARED_LIBS ON CACHE BOOL "" FORCE)
    set(GGML_RPC ON CACHE BOOL "" FORCE)
    set(GGML_VULKAN ${SILICA_WITH_VULKAN} CACHE BOOL "" FORCE)
    set(GGML_OPENCL ${SILICA_WITH_OPENCL} CACHE BOOL "" FORCE)
    set(GGML_CUDA ${SILICA_WITH_CUDA} CACHE BOOL "" FORCE)
    if(SILICA_WITH_OPENCL)
        set(GGML_OPENCL_EMBED_KERNELS ON CACHE BOOL "" FORCE)
        set(GGML_OPENCL_USE_ADRENO_KERNELS ON CACHE BOOL "" FORCE)
        set(GGML_OPENCL_USE_ADRENO_BIN_KERNELS OFF CACHE BOOL "" FORCE)
        set(GGML_OPENCL_ADRENO_BIN_KERNELS_FETCH OFF CACHE BOOL "" FORCE)
        FetchContent_Declare(
            opencl_headers
            URL "https://github.com/KhronosGroup/OpenCL-Headers/archive/refs/tags/v2024.10.24.tar.gz"
            URL_HASH "SHA256=159f2a550592bae49859fee83d372acd152328fdf95c0dcd8b9409f8fad5db93"
        )
        FetchContent_Populate(opencl_headers)
        add_library(silica_opencl_shim STATIC opencl_dl_shim.cpp)
        target_compile_definitions(silica_opencl_shim PRIVATE CL_TARGET_OPENCL_VERSION=300)
        target_include_directories(silica_opencl_shim PUBLIC "${opencl_headers_SOURCE_DIR}")
        target_link_libraries(silica_opencl_shim PUBLIC dl)
        set(_silica_opencl_cmake_dir "${CMAKE_CURRENT_BINARY_DIR}/opencl-cmake")
        file(MAKE_DIRECTORY "${_silica_opencl_cmake_dir}")
        file(WRITE "${_silica_opencl_cmake_dir}/OpenCLConfig.cmake"
"set(OpenCL_FOUND TRUE)
set(OpenCL_INCLUDE_DIRS \"${opencl_headers_SOURCE_DIR}\")
set(OpenCL_LIBRARIES silica_opencl_shim dl)
if(NOT TARGET OpenCL::OpenCL)
    add_library(OpenCL::OpenCL ALIAS silica_opencl_shim)
endif()
")
        set(OpenCL_DIR "${_silica_opencl_cmake_dir}" CACHE PATH "" FORCE)
        set(OpenCL_INCLUDE_DIR "${opencl_headers_SOURCE_DIR}" CACHE PATH "" FORCE)
        set(OpenCL_LIBRARY silica_opencl_shim CACHE STRING "" FORCE)
        list(PREPEND CMAKE_PREFIX_PATH "${_silica_opencl_cmake_dir}")
        add_compile_definitions(SILICA_WITH_OPENCL=1)
    endif()
    if(SILICA_WITH_CUDA)
        set(GGML_CUDA ON CACHE BOOL "" FORCE)
        # CUDA on Android requires NDK with CUDA toolchain (r27b+)
        # Set CUDAToolkit_ROOT to point to NDK CUDA installation
        add_compile_definitions(SILICA_WITH_CUDA=1)
    endif()
    set(GGML_CPU_ALL_VARIANTS ON CACHE BOOL "" FORCE)
    set(GGML_BACKEND_DL ON CACHE BOOL "" FORCE)
    set(GGML_CPU_KLEIDIAI ON CACHE BOOL "" FORCE)
    set(GGML_CPU_REPACK ON CACHE BOOL "" FORCE)
    set(GGML_LLAMAFILE OFF CACHE BOOL "" FORCE)
    set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
    set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
    set(GGML_BUILD_TESTS OFF CACHE BOOL "" FORCE)
    set(GGML_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
    set(LLAMA_OPENSSL OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_COMMON OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_TESTS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_TOOLS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_SERVER OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_UI OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_APP OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_MTMD OFF CACHE BOOL "" FORCE)
    set(LLAMA_CURL OFF CACHE BOOL "" FORCE)
    if(SILICA_WITH_VULKAN)
        # CMake 3.22 FetchContent mangles hyphenated names, so declare under a hyphen-free
        # name and expose the result via a SPIRV-Headers config shim that ggml-vulkan's
        # find_package(SPIRV-Headers CONFIG REQUIRED) can consume.
        FetchContent_Declare(
            spirv_headers
            GIT_REPOSITORY https://github.com/KhronosGroup/SPIRV-Headers
            GIT_TAG vulkan-sdk-1.4.357.0
            GIT_SHALLOW TRUE
        )
        FetchContent_Populate(spirv_headers)
        set(SPIRV_HEADERS_CONFIG_DIR "${CMAKE_CURRENT_BINARY_DIR}/spirv-headers-config")
        file(MAKE_DIRECTORY "${SPIRV_HEADERS_CONFIG_DIR}")
        file(WRITE "${SPIRV_HEADERS_CONFIG_DIR}/SPIRV-HeadersConfig.cmake"
            "if(NOT TARGET SPIRV-Headers::SPIRV-Headers)\nadd_library(SPIRV-Headers::SPIRV-Headers INTERFACE IMPORTED)\ntarget_include_directories(SPIRV-Headers::SPIRV-Headers INTERFACE \"${spirv_headers_SOURCE_DIR}/include\")\nendif()\n")
        set(SPIRV-Headers_DIR "${SPIRV_HEADERS_CONFIG_DIR}" CACHE PATH "" FORCE)
    endif()

    # Vulkan shader generation runs as a host (non-Android) ExternalProject. Give ggml a
    # self-contained host toolchain: explicit host gcc/g++ (MSYS2 MinGW) + the parent Ninja
    # path, so the sub-configure neither needs the Android sysroot nor "finds no build
    # program for Ninja". All paths are forward-slashed (raw backslashes break CMake args).
    if(SILICA_WITH_VULKAN)
        file(TO_CMAKE_PATH "${CMAKE_MAKE_PROGRAM}" SILICA_NINJA_PATH_FWD)
        set(VULKAN_HOST_TOOLCHAIN "${CMAKE_CURRENT_BINARY_DIR}/vulkan-host-toolchain.cmake")
        if(CMAKE_HOST_WIN32)
            find_program(SILICA_HOST_GCC NAMES gcc HINTS "C:/msys64/mingw64/bin" "C:/msys64/usr/bin" NO_CMAKE_FIND_ROOT_PATH)
            find_program(SILICA_HOST_GXX NAMES g++ HINTS "C:/msys64/mingw64/bin" "C:/msys64/usr/bin" NO_CMAKE_FIND_ROOT_PATH)
            if(NOT SILICA_HOST_GCC)
                set(SILICA_HOST_GCC gcc)
            endif()
            if(NOT SILICA_HOST_GXX)
                set(SILICA_HOST_GXX g++)
            endif()
            file(TO_CMAKE_PATH "${SILICA_HOST_GCC}" SILICA_HOST_GCC_FWD)
            file(TO_CMAKE_PATH "${SILICA_HOST_GXX}" SILICA_HOST_GXX_FWD)
            # MSYS2 gcc.exe needs its own bin dirs on PATH to find cc1/DLLs; wrap it in a
            # .cmd that prepends them, because a toolchain file cannot set the environment.
            set(SILICA_HOST_WRAP_DIR "${CMAKE_CURRENT_BINARY_DIR}/host-compiler-wrappers")
            file(MAKE_DIRECTORY "${SILICA_HOST_WRAP_DIR}")
            file(WRITE "${SILICA_HOST_WRAP_DIR}/silica-host-gcc.cmd"
                "@echo off\r\nset \"PATH=C:/msys64/mingw64/bin;C:/msys64/usr/bin;%PATH%\"\r\n\"${SILICA_HOST_GCC_FWD}\" %*\r\n")
            file(WRITE "${SILICA_HOST_WRAP_DIR}/silica-host-g++.cmd"
                "@echo off\r\nset \"PATH=C:/msys64/mingw64/bin;C:/msys64/usr/bin;%PATH%\"\r\n\"${SILICA_HOST_GXX_FWD}\" %*\r\n")
            file(TO_CMAKE_PATH "${SILICA_HOST_WRAP_DIR}/silica-host-gcc.cmd" SILICA_HOST_GCC_WRAP)
            file(TO_CMAKE_PATH "${SILICA_HOST_WRAP_DIR}/silica-host-g++.cmd" SILICA_HOST_GXX_WRAP)
            file(WRITE "${VULKAN_HOST_TOOLCHAIN}"
"set(CMAKE_SYSTEM_NAME \"${CMAKE_HOST_SYSTEM_NAME}\")
set(CMAKE_SYSTEM_PROCESSOR \"${CMAKE_HOST_SYSTEM_PROCESSOR}\")
set(CMAKE_C_COMPILER \"${SILICA_HOST_GCC_WRAP}\")
set(CMAKE_CXX_COMPILER \"${SILICA_HOST_GXX_WRAP}\")
set(CMAKE_MAKE_PROGRAM \"${SILICA_NINJA_PATH_FWD}\" CACHE FILEPATH \"\" FORCE)
# Statically link host tools (vulkan-shaders-gen) so they run without MSYS2 runtime
# DLLs on PATH when ninja spawns them from the Gradle environment.
set(CMAKE_EXE_LINKER_FLAGS \"-static -static-libgcc -static-libstdc++\")
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE NEVER)
")
            # The NDK ships libvulkan.so but no glslc; use the MSYS2 UCRT64 glslc. glslc.exe
            # crashes with 0xC0000135 unless its bin dir is on PATH (some deps resolve via
            # PATH, not the exe dir), and vulkan-shaders-gen spawns it with CreateProcessA
            # (which cannot run .cmd wrappers). So compile a tiny wrapper .exe that prepends
            # the DLL dir to PATH and re-execs the real glslc, and point FindVulkan at it.
            find_program(SILICA_HOST_GLSLC NAMES glslc HINTS "$ENV{SILICA_VULKAN_SDK}/bin" "$ENV{VULKAN_SDK}/bin" "C:/msys64/ucrt64/bin" "C:/msys64/mingw64/bin" NO_CMAKE_FIND_ROOT_PATH)
            if(SILICA_HOST_GLSLC)
                file(TO_CMAKE_PATH "${SILICA_HOST_GLSLC}" SILICA_HOST_GLSLC_FWD)
                get_filename_component(SILICA_GLSLC_BIN_DIR "${SILICA_HOST_GLSLC_FWD}" DIRECTORY)
                file(TO_CMAKE_PATH "${SILICA_GLSLC_BIN_DIR}" SILICA_GLSLC_BIN_FWD)
                set(SILICA_GLSLC_WRAP_C "${SILICA_HOST_WRAP_DIR}/glslc-wrap.c")
                file(WRITE "${SILICA_GLSLC_WRAP_C}"
"#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <string.h>
#include <stdio.h>
int main(void) {
    char path[8192];
    GetEnvironmentVariableA(\"PATH\", path, sizeof(path));
    char newpath[16384];
    snprintf(newpath, sizeof(newpath), \"${SILICA_GLSLC_BIN_FWD};%s\", path);
    newpath[sizeof(newpath) - 1] = '\\0';
    SetEnvironmentVariableA(\"PATH\", newpath);
    char* cl = GetCommandLineA();
    char* p = cl;
    if (*p == '\"') { p = strchr(p + 1, '\"'); if (p) p++; } else { while (*p && *p != ' ') p++; }
    while (*p == ' ') p++;
    char cmd[16384];
    snprintf(cmd, sizeof(cmd), \"\\\"${SILICA_HOST_GLSLC_FWD}\\\" %s\", p);
    cmd[sizeof(cmd) - 1] = '\\0';
    STARTUPINFOA si; ZeroMemory(&si, sizeof(si)); si.cb = sizeof(si);
    PROCESS_INFORMATION pi; ZeroMemory(&pi, sizeof(pi));
    if (!CreateProcessA(NULL, cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi)) return 1;
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 0; GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess); CloseHandle(pi.hThread);
    return (int)code;
}
")
                set(SILICA_GLSLC_WRAP_EXE "${SILICA_HOST_WRAP_DIR}/glslc-wrap.exe")
                file(TO_CMAKE_PATH "${SILICA_GLSLC_WRAP_EXE}" SILICA_GLSLC_WRAP_FWD)
                execute_process(
                    COMMAND cmd /c "${SILICA_HOST_GCC_WRAP}" -O2 -o "${SILICA_GLSLC_WRAP_FWD}" "${SILICA_GLSLC_WRAP_C}"
                    RESULT_VARIABLE SILICA_GLSLC_WRAP_RESULT
                    OUTPUT_VARIABLE SILICA_GLSLC_WRAP_OUT
                    ERROR_VARIABLE SILICA_GLSLC_WRAP_ERR
                )
                if(SILICA_GLSLC_WRAP_RESULT EQUAL 0 AND EXISTS "${SILICA_GLSLC_WRAP_EXE}")
                    set(Vulkan_GLSLC_EXECUTABLE "${SILICA_GLSLC_WRAP_FWD}" CACHE FILEPATH "" FORCE)
                else()
                    message(WARNING "glslc wrapper build failed (${SILICA_GLSLC_WRAP_RESULT}): ${SILICA_GLSLC_WRAP_ERR}; falling back to raw glslc")
                    set(Vulkan_GLSLC_EXECUTABLE "${SILICA_HOST_GLSLC_FWD}" CACHE FILEPATH "" FORCE)
                endif()
            endif()
        else()
            find_program(SILICA_HOST_GCC NAMES gcc cc NO_CMAKE_FIND_ROOT_PATH)
            find_program(SILICA_HOST_GXX NAMES g++ c++ NO_CMAKE_FIND_ROOT_PATH)
            if(NOT SILICA_HOST_GCC)
                set(SILICA_HOST_GCC cc)
            endif()
            if(NOT SILICA_HOST_GXX)
                set(SILICA_HOST_GXX c++)
            endif()
            file(WRITE "${VULKAN_HOST_TOOLCHAIN}"
"set(CMAKE_SYSTEM_NAME \"${CMAKE_HOST_SYSTEM_NAME}\")
set(CMAKE_SYSTEM_PROCESSOR \"${CMAKE_HOST_SYSTEM_PROCESSOR}\")
set(CMAKE_C_COMPILER \"${SILICA_HOST_GCC}\")
set(CMAKE_CXX_COMPILER \"${SILICA_HOST_GXX}\")
set(CMAKE_MAKE_PROGRAM \"${SILICA_NINJA_PATH_FWD}\" CACHE FILEPATH \"\" FORCE)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE NEVER)
")
            find_program(SILICA_HOST_GLSLC NAMES glslc HINTS "$ENV{SILICA_VULKAN_SDK}/bin" "$ENV{VULKAN_SDK}/bin" NO_CMAKE_FIND_ROOT_PATH)
            if(SILICA_HOST_GLSLC)
                set(Vulkan_GLSLC_EXECUTABLE "${SILICA_HOST_GLSLC}" CACHE FILEPATH "" FORCE)
            endif()
        endif()
        if(NOT Vulkan_GLSLC_EXECUTABLE)
            message(FATAL_ERROR "SILICA_WITH_VULKAN=ON requires a host glslc compiler (set SILICA_VULKAN_SDK or VULKAN_SDK, or install glslc on PATH)")
        endif()
        set(GGML_VULKAN_SHADERS_GEN_TOOLCHAIN "${VULKAN_HOST_TOOLCHAIN}" CACHE FILEPATH "" FORCE)
    endif()

    set(SILICA_LLAMA_TAG "v1.1.1" CACHE STRING "Pinned llama.cpp release tag")
    set(SILICA_LLAMA_SHA256 "fc070bab744397dba8bff7caf1b14346ff6305418da6a456ac5b74e293e4ed7b" CACHE STRING "Pinned SHA-256 of llama.cpp release archive")
    FetchContent_Declare(
        llama_cpp
        URL "https://github.com/ggml-org/llama.cpp/archive/refs/tags/${SILICA_LLAMA_TAG}.tar.gz"
        URL_HASH "SHA256=${SILICA_LLAMA_SHA256}"
    )
    # Populate without MakeAvailable: we add only the ggml subproject manually below.
    FetchContent_Populate(llama_cpp)

    # Guard against upstream ggml-rpc dereferencing host process pointers inside
    # GGML_OP_CUSTOM op_params (ggml_internal_op_id) during remote supports_op checks
    # on hybrid models (e.g. Qwen4 / Qwen3.5 GatedDeltaNet).
    set(_ggml_rpc_cpp "${llama_cpp_SOURCE_DIR}/ggml/src/ggml-rpc/ggml-rpc.cpp")
    if(EXISTS "${_ggml_rpc_cpp}")
        file(READ "${_ggml_rpc_cpp}" _ggml_rpc_src)
        string(REPLACE "\r\n" "\n" _ggml_rpc_src "${_ggml_rpc_src}")
        string(REPLACE
            "        response[i] = ggml_backend_dev_supports_op(dev, created[it->second]);"
            "        const struct ggml_tensor * node_op = created[it->second];\n        response[i] = (node_op->op == GGML_OP_CUSTOM) ? 0 : ggml_backend_dev_supports_op(dev, node_op);"
            _ggml_rpc_src "${_ggml_rpc_src}")
        string(FIND "${_ggml_rpc_src}" "node_op->op == GGML_OP_CUSTOM" _rpc_custom_guard_idx)
        if(_rpc_custom_guard_idx EQUAL -1)
            message(FATAL_ERROR "ggml-rpc GGML_OP_CUSTOM pointer guard patch did not land")
        endif()
        file(WRITE "${_ggml_rpc_cpp}" "${_ggml_rpc_src}")
    endif()

    if(SILICA_WITH_VULKAN)
        set(_ggml_vk_cpp "${llama_cpp_SOURCE_DIR}/ggml/src/ggml-vulkan/ggml-vulkan.cpp")
        if(EXISTS "${_ggml_vk_cpp}")
            file(READ "${_ggml_vk_cpp}" _ggml_vk_src)
            string(REPLACE "\r\n" "\n" _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "if (api_version < VK_API_VERSION_1_2) {\n        GGML_LOG_ERROR(\"ggml_vulkan: Error: Vulkan 1.2 required.\");\n        throw vk::SystemError(vk::Result::eErrorFeatureNotPresent, \"Vulkan 1.2 required\");\n    }"
                "if (api_version < VK_API_VERSION_1_1) {\n        GGML_LOG_ERROR(\"ggml_vulkan: Error: Vulkan 1.1 required.\");\n        throw vk::SystemError(vk::Result::eErrorFeatureNotPresent, \"Vulkan 1.1 required\");\n    }"
                _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "    return vk11_features.storageBuffer16BitAccess;"
                "    if (vk11_features.storageBuffer16BitAccess) {\n        return true;\n    }\n    VkPhysicalDevice16BitStorageFeatures ext16_features{};\n    ext16_features.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES;\n    device_features2.pNext = &ext16_features;\n    vkGetPhysicalDeviceFeatures2(vkdev, &device_features2);\n    return ext16_features.storageBuffer16BitAccess;"
                _ggml_vk_src "${_ggml_vk_src}")
            # Zero-initialize Vulkan 1.1/1.2 feature & property structs (on Vulkan 1.1 devices,
            # vkGetPhysicalDeviceFeatures2 skips unknown VK_1_2 sTypes leaving stack garbage)
            # and guard Vulkan 1.2 buffer_device_address / memory_model on API >= 1.2 + valid proc.
            string(REPLACE
                "VkPhysicalDeviceVulkan11Features vk11_features;"
                "VkPhysicalDeviceVulkan11Features vk11_features{};"
                _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "VkPhysicalDeviceVulkan12Features vk12_features;"
                "VkPhysicalDeviceVulkan12Features vk12_features{};"
                _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "VkPhysicalDeviceVulkan12Properties vk12_props;"
                "VkPhysicalDeviceVulkan12Properties vk12_props{};"
                _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "device->buffer_device_address = vk12_features.bufferDeviceAddress;"
                "device->buffer_device_address = vk12_features.bufferDeviceAddress && (device->properties.apiVersion >= VK_API_VERSION_1_2) && (VULKAN_HPP_DEFAULT_DISPATCHER.vkGetBufferDeviceAddress != nullptr);"
                _ggml_vk_src "${_ggml_vk_src}")
            string(REPLACE
                "device->vulkan_memory_model = vk12_features.vulkanMemoryModel;"
                "device->vulkan_memory_model = vk12_features.vulkanMemoryModel && (device->properties.apiVersion >= VK_API_VERSION_1_2);"
                _ggml_vk_src "${_ggml_vk_src}")
            # Assert the ggml-vulkan patches actually landed (upstream may have changed).
            string(FIND "${_ggml_vk_src}" "if (api_version < VK_API_VERSION_1_1)" _patched_api_idx)
            if(_patched_api_idx EQUAL -1)
                message(FATAL_ERROR "Vulkan spike patch did not land: ggml-vulkan api_version 1.2->1.1 replacement missed (upstream changed)")
            endif()
            string(FIND "${_ggml_vk_src}" "VkPhysicalDeviceVulkan11Features vk11_features{};" _zero_init_idx)
            if(_zero_init_idx EQUAL -1)
                message(FATAL_ERROR "Vulkan spike patch did not land: vk11_features zero-init replacement missed (upstream changed)")
            endif()
            string(FIND "${_ggml_vk_src}" "VkPhysicalDevice16BitStorageFeatures ext16_features{};" _ext16_patch_idx)
            if(_ext16_patch_idx EQUAL -1)
                message(WARNING "Vulkan spike patch missed: storageBuffer16BitAccess fallback (ext16_features) matched zero times")
            endif()
            string(FIND "${_ggml_vk_src}" "VkPhysicalDeviceVulkan12Features vk12_features{};" _vk12_feat_idx)
            if(_vk12_feat_idx EQUAL -1)
                message(WARNING "Vulkan spike patch missed: vk12_features zero-init matched zero times")
            endif()
            string(FIND "${_ggml_vk_src}" "VkPhysicalDeviceVulkan12Properties vk12_props{};" _vk12_props_idx)
            if(_vk12_props_idx EQUAL -1)
                message(WARNING "Vulkan spike patch missed: vk12_props zero-init matched zero times")
            endif()
            string(FIND "${_ggml_vk_src}" "device->properties.apiVersion >= VK_API_VERSION_1_2) && (VULKAN_HPP_DEFAULT_DISPATCHER.vkGetBufferDeviceAddress != nullptr)" _bda_guard_idx)
            if(_bda_guard_idx EQUAL -1)
                message(WARNING "Vulkan spike patch missed: buffer_device_address 1.2 guard matched zero times")
            endif()
            string(FIND "${_ggml_vk_src}" "vk12_features.vulkanMemoryModel && (device->properties.apiVersion >= VK_API_VERSION_1_2)" _vmm_guard_idx)
            if(_vmm_guard_idx EQUAL -1)
                message(WARNING "Vulkan spike patch missed: vulkan_memory_model 1.2 guard matched zero times")
            endif()
            file(WRITE "${_ggml_vk_cpp}" "${_ggml_vk_src}")
        endif()

        set(_ggml_vk_buf_cpp "${llama_cpp_SOURCE_DIR}/ggml/src/ggml-vulkan/ggml-vulkan-buffers.cpp")
        if(EXISTS "${_ggml_vk_buf_cpp}")
            file(READ "${_ggml_vk_buf_cpp}" _ggml_vk_buf_src)
            string(REPLACE "\r\n" "\n" _ggml_vk_buf_src "${_ggml_vk_buf_src}")
            string(REPLACE
                "    if (device->buffer_device_address) {"
                "    if (device->buffer_device_address && VULKAN_HPP_DEFAULT_DISPATCHER.vkGetBufferDeviceAddress != nullptr) {"
                _ggml_vk_buf_src "${_ggml_vk_buf_src}")
            string(FIND "${_ggml_vk_buf_src}" "device->buffer_device_address && VULKAN_HPP_DEFAULT_DISPATCHER.vkGetBufferDeviceAddress != nullptr" _buf_guard_idx)
            if(_buf_guard_idx EQUAL -1)
                message(FATAL_ERROR "Vulkan spike patch did not land: buffer_device_address guard replacement missed (upstream changed)")
            endif()
            file(WRITE "${_ggml_vk_buf_cpp}" "${_ggml_vk_buf_src}")
        endif()
    endif()

    # Keep AGP's output directory before llama.cpp root CMakeLists overrides it to ${CMAKE_BINARY_DIR}/bin.
    set(_silica_orig_lib_out "${CMAKE_LIBRARY_OUTPUT_DIRECTORY}")
    set(_silica_orig_rt_out "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}")
    add_subdirectory(${llama_cpp_SOURCE_DIR}/ggml ${llama_cpp_BINARY_DIR}/ggml)
    add_subdirectory(${llama_cpp_SOURCE_DIR} ${llama_cpp_BINARY_DIR}/llama_cpp)
    if(TARGET llama AND DEFINED _silica_orig_lib_out AND NOT "${_silica_orig_lib_out}" STREQUAL "")
        set_target_properties(llama PROPERTIES
            LIBRARY_OUTPUT_DIRECTORY "${_silica_orig_lib_out}"
            RUNTIME_OUTPUT_DIRECTORY "${_silica_orig_rt_out}"
        )
    endif()
    # The NDK sysroot ships vulkan.h but not the C++ binding vulkan.hpp. Copy ONLY the
    # vulkan/ header subfolder from MSYS2 UCRT64 into an isolated include dir (adding the
    # whole ucrt64/include would shadow the NDK libc++ headers with mingw's _mingw.h),
    # and expose that to the ggml-vulkan target.
    if(SILICA_WITH_VULKAN AND TARGET ggml-vulkan)
        find_path(
            SILICA_VULKAN_HPP_ROOT
            vulkan/vulkan.hpp
            HINTS
                "$ENV{SILICA_VULKAN_SDK}/include"
                "$ENV{VULKAN_SDK}/include"
                "C:/msys64/ucrt64/include"
                "C:/msys64/mingw64/include"
            NO_CMAKE_FIND_ROOT_PATH
        )
        if(NOT SILICA_VULKAN_HPP_ROOT)
            FetchContent_Declare(
                vulkan_headers
                GIT_REPOSITORY https://github.com/KhronosGroup/Vulkan-Headers
                GIT_TAG vulkan-sdk-1.4.357.0
                GIT_SHALLOW TRUE
            )
            FetchContent_Populate(vulkan_headers)
            set(SILICA_VULKAN_HPP_ROOT "${vulkan_headers_SOURCE_DIR}/include")
        endif()
        if(SILICA_VULKAN_HPP_ROOT)
            set(SILICA_VULKAN_ISOLATED_INCLUDE "${CMAKE_CURRENT_BINARY_DIR}/vulkan-headers-isolated")
            file(REMOVE_RECURSE "${SILICA_VULKAN_ISOLATED_INCLUDE}")
            file(COPY "${SILICA_VULKAN_HPP_ROOT}/vulkan" DESTINATION "${SILICA_VULKAN_ISOLATED_INCLUDE}")
            if(EXISTS "${SILICA_VULKAN_HPP_ROOT}/vk_video")
                file(COPY "${SILICA_VULKAN_HPP_ROOT}/vk_video" DESTINATION "${SILICA_VULKAN_ISOLATED_INCLUDE}")
            endif()
            target_include_directories(ggml-vulkan BEFORE PRIVATE "${SILICA_VULKAN_ISOLATED_INCLUDE}")
        endif()
        # ggml-vulkan-types.h includes <spirv/unified1/spirv.hpp> from SPIRV-Headers.
        if(DEFINED spirv_headers_SOURCE_DIR)
            target_include_directories(ggml-vulkan BEFORE PRIVATE "${spirv_headers_SOURCE_DIR}/include")
        endif()
    endif()
    # llama.cpp v1.1.1 ggml targets with GGML_BACKEND_DL=ON + GGML_CPU_ALL_VARIANTS=ON:
    # ggml + ggml-base are shared libraries, while ggml-cpu-*, ggml-rpc, and optional
    # ggml-vulkan are dynamically loaded MODULE libraries placed in the same output directory.
    set(SILICA_GGML_LIBS ggml ggml-base)
    if(SILICA_WITH_VULKAN)
        add_compile_definitions(SILICA_VULKAN_RPC=1)
    endif()

    set(SILICA_GGML_INCLUDE_DIRS "${llama_cpp_SOURCE_DIR}/ggml/include")
    add_compile_definitions(SILICA_WITH_GGML=1)
endif()

add_library(rpc_server_probe SHARED rpc_server.cpp)
target_compile_definitions(rpc_server_probe PRIVATE RPC_SERVER_LIBRARY_ONLY=1 SILICA_HAS_JNI=1)
target_include_directories(rpc_server_probe PRIVATE ${SILICA_GGML_INCLUDE_DIRS})

find_library(log-lib log)
if(log-lib)
    target_link_libraries(rpc_server_probe PRIVATE ${log-lib} dl ${SILICA_GGML_LIBS})
else()
    target_link_libraries(rpc_server_probe PRIVATE dl ${SILICA_GGML_LIBS})
endif()

add_executable(rpc_server_exec rpc_server.cpp)
set_target_properties(rpc_server_exec PROPERTIES PREFIX "lib" SUFFIX ".so")
target_include_directories(rpc_server_exec PRIVATE ${SILICA_GGML_INCLUDE_DIRS})
if(log-lib)
    target_link_libraries(rpc_server_exec PRIVATE ${log-lib} dl ${SILICA_GGML_LIBS})
else()
    target_link_libraries(rpc_server_exec PRIVATE dl ${SILICA_GGML_LIBS})
endif()

if(SILICA_WITH_GGML AND TARGET llama)
    add_library(silica_standalone_jni SHARED standalone_jni.cpp)
    target_include_directories(silica_standalone_jni PRIVATE
        ${SILICA_GGML_INCLUDE_DIRS}
        "${llama_cpp_SOURCE_DIR}/include"
    )
    if(log-lib)
        target_link_libraries(silica_standalone_jni PRIVATE llama ${SILICA_GGML_LIBS} ${log-lib} dl)
    else()
        target_link_libraries(silica_standalone_jni PRIVATE llama ${SILICA_GGML_LIBS} dl)
    endif()
endif()

enable_testing()
add_executable(rpc_server_test rpc_server_test.cpp)
target_link_libraries(rpc_server_test PRIVATE dl)
add_test(NAME rpc_server_test COMMAND rpc_server_test)
