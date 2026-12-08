#!/usr/bin/env bash
# Builds Tidepool for Android: the Rust engine for each ABI, then the APK.
#
# Needs: Rust with the Android targets (rustup target add aarch64-linux-android
# x86_64-linux-android), the Android SDK (ANDROID_HOME) and NDK
# (ANDROID_NDK_HOME), and JDK 17 to 24 (for Gradle 8.14). The web UI must be built first
# (pnpm install && pnpm build in ui/), as for the desktop build.
#
# Options (environment):
#   TIDEPOOL_ABIS          ABIs to include (default "arm64-v8a x86_64")
#   TIDEPOOL_VERSION_CODE  Android versionCode (default 1)
#   TIDEPOOL_KEYSTORE ...  release signing, see android/app/build.gradle.kts
# Result: dist/tidepool-android.apk
set -euo pipefail
cd "$(dirname "$0")/.."

ndk="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_LATEST_HOME:-}}}"
[ -n "$ndk" ] && [ -d "$ndk" ] || { echo "Set ANDROID_NDK_HOME to the Android NDK folder" >&2; exit 1; }
case "$(uname -s)" in
  Linux) host=linux-x86_64 ;;
  Darwin) host=darwin-x86_64 ;;
  *) echo "Build on Linux or macOS" >&2; exit 1 ;;
esac
bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
api=26
# Phones have slow cores: optimize for speed rather than size (the desktop
# build uses opt-level "z"). The APK grows by a couple of MB.
export CARGO_PROFILE_RELEASE_OPT_LEVEL="${CARGO_PROFILE_RELEASE_OPT_LEVEL:-3}"
[ -f ui/dist/index.html ] || echo "warning: ui/dist is missing; the APK will show a placeholder page" >&2

for abi in ${TIDEPOOL_ABIS:-arm64-v8a x86_64}; do
  case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    armeabi-v7a) target=armv7-linux-androideabi ;;
    *) echo "Unknown ABI $abi" >&2; exit 1 ;;
  esac
  clang_target="$target"
  [ "$target" = armv7-linux-androideabi ] && clang_target=armv7a-linux-androideabi
  upper=$(echo "$target" | tr 'a-z-' 'A-Z_')
  lower=$(echo "$target" | tr '-' '_')
  echo "==> Building the engine for $abi ($target)"
  env \
    "CARGO_TARGET_${upper}_LINKER=$bin/${clang_target}${api}-clang" \
    "CC_${lower}=$bin/${clang_target}${api}-clang" \
    "AR_${lower}=$bin/llvm-ar" \
    cargo build --release --locked --target "$target"
  mkdir -p "android/app/src/main/jniLibs/$abi"
  cp "target/$target/release/tidepool" "android/app/src/main/jniLibs/$abi/libtidepool.so"
done

echo "==> Building the APK"
(cd android && ./gradlew --no-daemon assembleRelease)
mkdir -p dist
cp android/app/build/outputs/apk/release/app-release.apk dist/tidepool-android.apk
echo "==> dist/tidepool-android.apk"
