#!/usr/bin/env python3
"""Build the staged RingRTC adapter against a Signal ARMv7 WebRTC archive."""
import argparse
import os
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess


ROOT = Path(__file__).resolve().parents[1]
TARGET = "armv7-unknown-linux-gnueabihf"


def build(ringrtc, zig, scratch):
    ringrtc, zig, scratch = (p.resolve() for p in (ringrtc, zig, scratch))
    scratch.mkdir(parents=True, exist_ok=True)
    webrtc = ringrtc / "out/signaljibo-armv7/libwebrtc.a"
    if not webrtc.is_file():
        raise ValueError("Build the exact ARMv7 WebRTC archive first")
    obj = ringrtc / "out/release/obj"
    obj.mkdir(parents=True, exist_ok=True)
    shutil.copy2(webrtc, obj / "libwebrtc.a")
    subprocess.run(["python3", str(ROOT / "tools/stage-ringrtc-media.py"), "--ringrtc", str(ringrtc)], check=True)

    # BEam's media input/output uses ALSA. Cubeb's lazy ALSA backend avoids
    # requiring a PulseAudio daemon or a newer shared PulseAudio library.
    config = ringrtc / ".cargo/config.toml"
    text = config.read_text()
    requirement = 'LIBCUBEB_SYS_REQUIRE_PULSE = "1"'
    if text.count(requirement) != 1:
        raise ValueError("Unexpected RingRTC audio backend configuration")
    config.write_text(text.replace(requirement, ''))

    # BEam's ALSA "default" PCM is for recording and MediaOut is for
    # playback. Cubeb's ALSA enumeration probes the default playback PCM,
    # which Jibo lacks, so select those named devices explicitly.
    audio = ringrtc / "src/rust/src/webrtc/audio_device_module.rs"
    marker = "    fn preferred_devid_for(&mut self, device_type: DeviceType) -> Option<DeviceId> {"
    content = audio.read_text()
    if content.count(marker) != 1:
        raise ValueError("Unexpected RingRTC audio device selection")
    content = content.replace(marker, marker + """
        if self.ctx.backend_id() == "alsa" {
            return Some(match device_type {
                DeviceType::Input => c"default".as_ptr().cast(),
                DeviceType::Output => c"MediaOut".as_ptr().cast(),
            });
        }
""", 1)
    content = content.replace('Context::init(Some(ADM_CONTEXT), None)', 'Context::init(Some(ADM_CONTEXT), Some(c"alsa"))', 1)
    # Cubeb ALSA does not implement hot-plug device notifications. Jibo's
    # explicitly named devices are fixed, so this backend needs no callbacks.
    for method in ("register_device_collection_changed", "deregister_device_collection_changed"):
        marker = f"    fn {method}(\n        &mut self,\n        device_type: DeviceType,\n    ) -> anyhow::Result<()> {{"
        if content.count(marker) != 1:
            raise ValueError("Unexpected RingRTC audio notifications")
        content = content.replace(marker, marker + '\n        if self.ctx.backend_id() == "alsa" { return Ok(()); }', 1)
    audio.write_text(content)

    # Signal's WebRTC archive includes Chromium's own libc++ and libc++abi.
    # Use its ABI namespace for the small cubeb C++ layer and link it exactly
    # once, without Zig's competing libc++ runtime.
    source = ringrtc / "src/rust/build.rs"
    text = source.read_text()
    line = 'println!("cargo:rustc-link-lib=stdc++");'
    if text.count(line) != 1:
        raise ValueError("Unexpected RingRTC native C++ runtime configuration")
    text = text.replace('println!("cargo:rustc-link-lib=webrtc");', 'println!("cargo:rustc-link-lib=static=webrtc");')
    text = text.replace(line, '')
    # build.rs executes on the host; use the target OS for linker selection.
    text = text.replace('if cfg!(target_os = "macos") {', 'if target_os == "macos" {', 1)
    text = text.replace('else if cfg!(target_os = "windows") {', 'else if target_os == "windows" {', 1)
    source.write_text(text)

    wrapper = runpy.run_path(str(ROOT / "tools/build-signaljibo-arm.py"))["write_wrapper"]
    for name, tool in (("arm-cc","cc"),("arm-cxx","c++"),("arm-ar","ar"),("arm-ranlib","ranlib")):
        wrapper(scratch/name, zig, tool)
    linker = scratch/"arm-linker"
    linker.write_text("\n".join([
        "#!/bin/bash", "set -eu", "args=()", 'for arg in "$@"; do',
        '  case "$arg" in -lstdc++|-lc++) ;; *) args+=("$arg");; esac',
        'done', f'exec {shlex.quote(str(scratch/"arm-cxx"))} -nostdlib++ "${{args[@]}}"', ""]))
    linker.chmod(0o755)
    sysroot = ringrtc / "src/webrtc/src/build/linux/debian_bullseye_armhf-sysroot"
    includes=scratch/"media-include"
    includes.mkdir(exist_ok=True)
    alsa=sysroot/"usr/include/alsa"
    if not alsa.is_dir():
        alsa=Path("/usr/include/alsa")
    if not (alsa/"asoundlib.h").is_file():
        raise ValueError("ALSA development headers are required")
    if not (includes/"alsa").exists():
        (includes/"alsa").symlink_to(alsa,target_is_directory=True)
    # Cubeb loads libasound.so.2 at runtime. Do not link newer sysroot audio libraries.
    pkg_config=scratch/"pkgconfig"
    pkg_config.mkdir(exist_ok=True)
    toolchain=scratch/"arm-toolchain.cmake"
    toolchain.write_text("\n".join([
        "set(CMAKE_SYSTEM_NAME Linux)", "set(CMAKE_SYSTEM_PROCESSOR armv7)",
        *[f'set(CMAKE_{kind} "{scratch / name}")' for kind,name in
          [("C_COMPILER","arm-cc"),("CXX_COMPILER","arm-cxx"),("AR","arm-ar"),("RANLIB","arm-ranlib")]],
        "set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)",
        f'set(CMAKE_C_FLAGS_INIT "-I{includes}")', f'set(CMAKE_CXX_FLAGS_INIT "-I{includes} -D_LIBCPP_ABI_NAMESPACE=__Cr")',
        ""]))
    suffix=TARGET.replace("-","_")
    env=os.environ.copy()
    env.update({
        f"CC_{suffix}":str(scratch/"arm-cc"),f"CXX_{suffix}":str(scratch/"arm-cxx"),
        f"AR_{suffix}":str(scratch/"arm-ar"),f"CMAKE_TOOLCHAIN_FILE_{suffix}":str(toolchain),
        f"CARGO_TARGET_{suffix.upper()}_LINKER":str(linker),
        "PKG_CONFIG_ALLOW_CROSS":"1",
        "PKG_CONFIG_LIBDIR":str(pkg_config),
        "PKG_CONFIG_PATH":"",
        f"CFLAGS_{suffix}":f"-I{includes}",
        f"CXXFLAGS_{suffix}":f"-I{includes} -D_LIBCPP_ABI_NAMESPACE=__Cr",
        "OUTPUT_DIR":str(ringrtc/"out"),
        "ZIG_GLOBAL_CACHE_DIR":str(scratch/"zig-cache"),
        "ZIG_LOCAL_CACHE_DIR":str(scratch/"zig-local-cache"),
    })
    subprocess.run(["rustup","target","add",TARGET],cwd=ringrtc,env=env,check=True)
    subprocess.run(["cargo","rustc","--release","-p","signaljibo-media","--target",TARGET,"--",
                    "-C",f"link-arg=-Wl,-T,{ROOT/'helper/tools/old-glibc-arm.ld'}"],
                   cwd=ringrtc,env=env,check=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ringrtc",type=Path,required=True)
    parser.add_argument("--zig",type=Path,required=True)
    parser.add_argument("--scratch",type=Path,required=True)
    args=parser.parse_args()
    build(args.ringrtc,args.zig,args.scratch)
