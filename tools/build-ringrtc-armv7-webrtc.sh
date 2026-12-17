#!/usr/bin/env bash
# Experimental source build of the exact Signal WebRTC revision for Linux ARMv7.
# The result must still be linked and checked against Jibo's glibc 2.17.
set -euo pipefail
if [[ "$(uname -s)" != Linux ]]; then
    echo "Run the WebRTC cross-build on a Linux host." >&2
    exit 2
fi
if [[ $# != 1 ]]; then
    echo "Usage: $0 /path/to/exact-ringrtc-checkout" >&2
    exit 2
fi
ringrtc=$(realpath "$1")
cd "$ringrtc"
command -v gclient >/dev/null
bin/prepare-workspace unix
cd src/webrtc/src
# prepare-workspace only sets up this link when the WebRTC checkout already exists.
# Copy the exact RingRTC headers so Siso can also discover them inside its source tree.
if [[ -L ringrtc/rffi/api ]]; then
    rm ringrtc/rffi/api
fi
mkdir -p ringrtc/rffi/api
cp -R "$ringrtc/src/rust/src/webrtc_include/." ringrtc/rffi/api/
test -f ringrtc/rffi/api/webrtc_common.h
python3 build/linux/sysroot_scripts/install-sysroot.py --arch=arm
# Match the upstream ARM64 workaround for experimental compact relocations.
sed -i '/^[^#].*--allow-experimental-crel/ s/^/#/' build/config/compiler/BUILD.gn
# Keep Signal's desktop settings and select the Jibo CPU/float ABI explicitly.
args='target_os="linux" target_cpu="arm" arm_version=7 arm_float_abi="hard" is_debug=false symbol_level=0 rtc_build_examples=false rtc_build_tools=false rtc_include_tests=false rtc_use_x11=false rtc_enable_sctp=false rtc_libvpx_build_vp9=true rtc_disable_trace_events=true rtc_opus_support_dred=true rtc_video_psnr=false rtc_enable_protobuf=false rtc_disable_metrics=true use_siso=true'
gn gen out/signaljibo-armv7 --args="$args"
third_party/siso/cipd/siso ninja -C out/signaljibo-armv7 webrtc
test -s out/signaljibo-armv7/obj/libwebrtc.a
tools_webrtc/libs/generate_licenses.py --target :webrtc out/signaljibo-armv7 out/signaljibo-armv7
mkdir -p "$ringrtc/out/signaljibo-armv7"
cp out/signaljibo-armv7/obj/libwebrtc.a out/signaljibo-armv7/LICENSE.md "$ringrtc/out/signaljibo-armv7/"
git rev-parse HEAD > "$ringrtc/out/signaljibo-armv7/webrtc-commit.txt"
