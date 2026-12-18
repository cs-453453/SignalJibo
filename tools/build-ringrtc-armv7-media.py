#!/usr/bin/env python3
"""Build the staged RingRTC adapter against a Signal ARMv7 WebRTC archive."""
import argparse
import os
from pathlib import Path
import runpy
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

    # The upstream Linux linker uses libstdc++. Match Zig's bundled libc++ when
    # targeting Jibo so the final executable is constrained to glibc 2.17.
    source = ringrtc / "src/rust/build.rs"
    text = source.read_text()
    line = 'println!("cargo:rustc-link-lib=stdc++");'
    if text.count(line) != 1:
        raise ValueError("Unexpected RingRTC native C++ runtime configuration")
    source.write_text(text.replace(line, 'println!("cargo:rustc-link-lib=c++");'))

    wrapper = runpy.run_path(str(ROOT / "tools/build-signaljibo-arm.py"))["write_wrapper"]
    for name, tool in (("arm-cc","cc"),("arm-cxx","c++"),("arm-ar","ar"),("arm-ranlib","ranlib")):
        wrapper(scratch/name, zig, tool)
    sysroot = ringrtc / "src/webrtc/src/build/linux/debian_bullseye_armhf-sysroot"
    if not sysroot.is_dir():
        raise ValueError("The ARMv7 WebRTC sysroot is unavailable")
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
        f'set(CMAKE_C_FLAGS_INIT "-I{includes}")', f'set(CMAKE_CXX_FLAGS_INIT "-I{includes}")',
        ""]))
    suffix=TARGET.replace("-","_")
    env=os.environ.copy()
    env.update({
        f"CC_{suffix}":str(scratch/"arm-cc"),f"CXX_{suffix}":str(scratch/"arm-cxx"),
        f"AR_{suffix}":str(scratch/"arm-ar"),f"CMAKE_TOOLCHAIN_FILE_{suffix}":str(toolchain),
        f"CARGO_TARGET_{suffix.upper()}_LINKER":str(scratch/"arm-cxx"),
        "PKG_CONFIG_ALLOW_CROSS":"1",
        "PKG_CONFIG_SYSROOT_DIR":str(sysroot),
        "PKG_CONFIG_LIBDIR":str(pkg_config),
        "PKG_CONFIG_PATH":"",
        f"CFLAGS_{suffix}":f"-I{includes}",
        f"CXXFLAGS_{suffix}":f"-I{includes}",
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
