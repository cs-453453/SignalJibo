#!/usr/bin/env python3
"""Cross-build the staged Signal native helper with Jibo's glibc ABI."""
import argparse
import os
import shlex
import subprocess
from pathlib import Path

TARGET = 'armv7-unknown-linux-gnueabihf'
ROOT = Path(__file__).resolve().parents[1]


def write_wrapper(path, zig, tool):
    lines = ['#!/bin/bash', 'set -eu']
    if tool in ('cc', 'c++'):
        lines += ['args=()', 'for arg in "$@"; do',
                  '  case "$arg" in --target=armv7-unknown-linux-gnueabihf) ;; *) args+=("$arg");; esac',
                  'done', f'exec {shlex.quote(str(zig))} {tool} -target arm-linux-gnueabihf.2.17 -mcpu=cortex_a15 "${{args[@]}}"']
    else:
        arguments = "ar --format=gnu" if tool == "ar" else tool
        lines.append(f'exec {shlex.quote(str(zig))} {arguments} "$@"')
    path.write_text('\n'.join(lines) + '\n')
    path.chmod(0o755)


def build(upstream, zig, scratch):
    upstream, zig, scratch = (path.resolve() for path in (upstream, zig, scratch))
    scratch.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update(ZIG_GLOBAL_CACHE_DIR=str(scratch / 'zig-cache'), ZIG_LOCAL_CACHE_DIR=str(scratch / 'zig-local-cache'))
    zig_lib = zig.parent / "lib"
    if not (zig_lib / "libc/include/arm-linux-gnu").is_dir():
        raise ValueError("use the official extracted Zig toolchain")
    for filename, tool in [('arm-cc', 'cc'), ('arm-cxx', 'c++'), ('arm-ar', 'ar'), ('arm-ranlib', 'ranlib')]:
        write_wrapper(scratch / filename, zig, tool)
    toolchain = scratch / 'arm-toolchain.cmake'
    toolchain.write_text('\n'.join([
        'set(CMAKE_SYSTEM_NAME Linux)', 'set(CMAKE_SYSTEM_PROCESSOR armv7)',
        *[f'set(CMAKE_{kind} "{scratch / filename}")' for kind, filename in
          [('C_COMPILER', 'arm-cc'), ('CXX_COMPILER', 'arm-cxx'), ('ASM_COMPILER', 'arm-cc'),
           ('AR', 'arm-ar'), ('RANLIB', 'arm-ranlib')]],
        'set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)', '']))
    suffix = TARGET.replace('-', '_')
    includes = [zig_lib / 'include'] + [zig_lib / 'libc/include' / part for part in
                                      ['arm-linux-gnu', 'generic-glibc', 'arm-linux-any', 'any-linux-any']]
    env.update({
        f'CC_{suffix}': str(scratch / 'arm-cc'), f'CXX_{suffix}': str(scratch / 'arm-cxx'),
        f'AR_{suffix}': str(scratch / 'arm-ar'), f'CMAKE_TOOLCHAIN_FILE_{suffix}': str(toolchain),
        f'CARGO_TARGET_{suffix.upper()}_LINKER': str(scratch / 'arm-cxx'),
        f'BINDGEN_EXTRA_CLANG_ARGS_{suffix}': ' '.join(f'-isystem {shlex.quote(str(path))}' for path in includes),
        'BORING_BSSL_RUST_CPPLIB': 'c++',
    })
    # Preserve the relocation layout that was verified on physical BEam Jibo.
    layout = ROOT / 'helper/tools/old-glibc-arm.ld'
    subprocess.run(['rustup', 'target', 'add', TARGET], cwd=upstream, env=env, check=True)
    subprocess.run(['cargo', 'rustc', '--locked', '--release', '-p', 'signaljibo-native',
                    '--target', TARGET, '--', '-C', f'link-arg=-Wl,-T,{layout}'], cwd=upstream, env=env, check=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--upstream', type=Path, required=True)
    parser.add_argument('--zig', type=Path, required=True)
    parser.add_argument('--scratch', type=Path, required=True)
    args = parser.parse_args()
    build(args.upstream, args.zig, args.scratch)
