#!/usr/bin/env bash
# =============================================================================
# scripts/setup_android_toolchain.sh
# Provision the JDK 17 + Android SDK (platforms, build-tools, CMake, NDK) needed
# to run the Android unit-test gate, then execute :app:testDebugUnitTest.
#
# Reproducible after a workspace restore (which strips installed SDK packages,
# caches and build output). Idempotent: skips steps whose outputs already exist.
#
# Environment overrides:
#   SILICA_TOOLCHAIN   toolchain root (default: $HOME/silica-toolchain)
#   ANDROID_HOME       Android SDK root (default: $SILICA_TOOLCHAIN/android-sdk)
#   JAVA_HOME          JDK root (default: $SILICA_TOOLCHAIN/jdk)
#   GRADLE_OPTS        extra gradle options
# =============================================================================
set -euo pipefail

TOOLCHAIN="${SILICA_TOOLCHAIN:-${HOME}/silica-toolchain}"
SDK_ROOT="${ANDROID_HOME:-${TOOLCHAIN}/android-sdk}"
export ANDROID_HOME="${SDK_ROOT}"
export ANDROID_SDK_ROOT="${SDK_ROOT}"
JDK_ROOT="${JAVA_HOME:-${TOOLCHAIN}/jdk}"
export JAVA_HOME="${JDK_ROOT}"

echo "=========================================================="
echo "  Silica Cluster - Android toolchain provision + test gate"
echo "=========================================================="
echo "TOOLCHAIN=${TOOLCHAIN}"
echo "ANDROID_HOME=${ANDROID_HOME}"
echo "JAVA_HOME=${JAVA_HOME}"

# -----------------------------------------------------------------------------
# 1. JDK 17
# -----------------------------------------------------------------------------
if [[ ! -x "${JAVA_HOME}/bin/java" ]]; then
  echo "[1/5] Provisioning JDK 17..."
  if [[ -f "${TOOLCHAIN}/jdk17.tar.gz" ]]; then
    tmp="$(mktemp -d)"
    tar -xzf "${TOOLCHAIN}/jdk17.tar.gz" -C "${tmp}"
    extracted="$(find "${tmp}" -maxdepth 1 -type d -name 'jdk-*' | head -n1)"
    if [[ -z "${extracted}" ]]; then
      echo "  [ERROR] no jdk-* directory in jdk17.tar.gz" >&2
      exit 1
    fi
    mkdir -p "${TOOLCHAIN}"
    rm -rf "${JAVA_HOME}"
    mv "${extracted}" "${JAVA_HOME}"
    rm -rf "${tmp}"
  else
    echo "  [ERROR] missing JDK archive: ${TOOLCHAIN}/jdk17.tar.gz" >&2
    echo "  Provide JDK 17 manually or set JAVA_HOME." >&2
    exit 1
  fi
else
  echo "[1/5] JDK 17 already present."
fi
export PATH="${JAVA_HOME}/bin:${PATH}"
java -version 2>&1 | head -n1

# -----------------------------------------------------------------------------
# 2. Android command-line tools
# -----------------------------------------------------------------------------
SDKMANAGER="${SDK_ROOT}/cmdline-tools/latest/bin/sdkmanager"
if [[ ! -x "${SDKMANAGER}" ]]; then
  echo "[2/5] Provisioning Android command-line tools..."
  if [[ -f "${TOOLCHAIN}/cmdtools.zip" ]]; then
    mkdir -p "${SDK_ROOT}"
    tmp="$(mktemp -d)"
    unzip -q "${TOOLCHAIN}/cmdtools.zip" -d "${tmp}"
    mkdir -p "${SDK_ROOT}/cmdline-tools"
    if [[ -d "${SDK_ROOT}/cmdline-tools/latest" ]]; then
      rm -rf "${SDK_ROOT}/cmdline-tools/latest"
    fi
    mv "${tmp}/cmdline-tools" "${SDK_ROOT}/cmdline-tools/latest"
    rm -rf "${tmp}"
  else
    echo "  [ERROR] missing cmdline-tools archive: ${TOOLCHAIN}/cmdtools.zip" >&2
    exit 1
  fi
fi
export PATH="${SDK_ROOT}/cmdline-tools/latest/bin:${PATH}"

# -----------------------------------------------------------------------------
# 3. Accept licenses
# -----------------------------------------------------------------------------
echo "[3/5] Accepting Android SDK licenses..."
yes | "${SDKMANAGER}" --licenses >/dev/null 2>&1 || true

# -----------------------------------------------------------------------------
# 4. Install required packages (idempotent)
# -----------------------------------------------------------------------------
need_install() {
  # $1 = sdkmanager package id, $2 = sentinel path that must exist
  [[ ! -e "$2" ]]
}

PACKAGES=()
if need_install "platforms;android-36.1" "${SDK_ROOT}/platforms/android-36.1"; then
  PACKAGES+=("platforms;android-36.1")
fi
if need_install "build-tools;36.0.0" "${SDK_ROOT}/build-tools/36.0.0"; then
  PACKAGES+=("build-tools;36.0.0")
fi
if need_install "cmake;3.22.1" "${SDK_ROOT}/cmake/3.22.1"; then
  PACKAGES+=("cmake;3.22.1")
fi
if need_install "ndk;26.1.10909125" "${SDK_ROOT}/ndk/26.1.10909125"; then
  PACKAGES+=("ndk;26.1.10909125")
fi

if [[ ${#PACKAGES[@]} -gt 0 ]]; then
  echo "[4/5] Installing SDK packages: ${PACKAGES[*]}"
  "${SDKMANAGER}" "${PACKAGES[@]}"
else
  echo "[4/5] All SDK packages already present."
fi

# -----------------------------------------------------------------------------
# 5. local.properties + gradle test gate
# -----------------------------------------------------------------------------
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${REPO_ROOT}"

echo "sdk.dir=${SDK_ROOT}" > local.properties
echo "[5/5] Running :app:testDebugUnitTest ..."
./gradlew :app:testDebugUnitTest --console=plain

echo "=========================================================="
echo "  Android unit-test gate PASSED"
echo "=========================================================="