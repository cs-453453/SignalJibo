#!/usr/bin/env python3
"""Package the development skill for a physical Jibo compatibility test."""
import argparse
import json
import re
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SKILL = ROOT / 'signaljibo'
STORE = ROOT / 'signaljibo-store'
MAX_ZIP, MAX_EXPANDED, MAX_ENTRIES = 32 * 1024 * 1024, 64 * 1024 * 1024, 1024


def legacy_lame(desktop):
    source=desktop / 'packages/lame/wrapper.mjs'
    wrapper=source.read_text()
    replacements={
        'import.meta.url': '""',
        'export default Module;': 'module.exports=Module;',
        'class ExitStatus{name="ExitStatus";constructor(status){': 'class ExitStatus{constructor(status){this.name="ExitStatus";',
        'wasmBinaryFile??=findWasmBinary();': 'if(wasmBinaryFile==null)wasmBinaryFile=findWasmBinary();',
        'Module["onAbort"]?.(what);': 'if(Module["onAbort"])Module["onAbort"](what);',
        'readyPromiseReject?.(e);': 'if(readyPromiseReject)readyPromiseReject(e);',
        'Module["onExit"]?.(code);': 'if(Module["onExit"])Module["onExit"](code);',
        'readyPromiseResolve?.(Module);': 'if(readyPromiseResolve)readyPromiseResolve(Module);',
        'Module["onRuntimeInitialized"]?.();': 'if(Module["onRuntimeInitialized"])Module["onRuntimeInitialized"]();',
    }
    for modern,legacy in replacements.items():
        if wrapper.count(modern)!=1:
            raise ValueError('Signal LAME wrapper compatibility changed: '+modern)
        wrapper=wrapper.replace(modern,legacy,1)
    return ('// Adapted from Signal Desktop packages/lame/wrapper.mjs (AGPL-3.0-only).\n'
            'var globalThis=typeof global!=="undefined"?global:window;\n'+wrapper).encode()


def package(binary, output, provenance, media=None, release_version=None, media_license=None, desktop=None):
    manifest = json.loads((STORE / 'manifest.json').read_text())
    metadata = json.loads((SKILL / 'package.json').read_text())
    if metadata['version'] != manifest['version']:
        raise ValueError('skill and store versions differ')
    if release_version is not None:
        if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", release_version):
            raise ValueError("invalid release-matched skill version")
        manifest["version"] = metadata["version"] = release_version
    data = binary.read_bytes()
    # ELF magic, 32-bit, little-endian, e_machine = ARM (40).
    if len(data) < 52 or data[:6] != b'\x7fELF\x01\x01' or data[18:20] != b'\x28\x00':
        raise ValueError('expected an ARM32 ELF binary')
    entries = {path.name: path.read_bytes() for path in STORE.iterdir() if path.is_file()}
    entries.update({f'signaljibo/{file.relative_to(SKILL).as_posix()}': file.read_bytes()
                    for file in SKILL.rglob('*') if file.is_file() and 'bin' not in file.relative_to(SKILL).parts})
    if media is not None:
        media_data=media.read_bytes()
        if len(media_data)<52 or media_data[:6]!=b'\x7fELF\x01\x01' or media_data[18:20]!=b'\x28\x00':
            raise ValueError("expected an ARM32 media executable")
        manifest["permissions"].append("microphone")
        entries["signaljibo/bin/signaljibo-media"]=media_data
        if media_license is not None:
            entries["signaljibo/licenses/WebRTC-LICENSE.md"]=media_license.read_bytes()
        for file in (ROOT/"media-native").rglob("*"):
            if file.is_file() and "target" not in file.parts:
                entries[f"signaljibo/media-source/{file.relative_to(ROOT/'media-native').as_posix()}"]=file.read_bytes()
    if desktop is not None:
        entries['signaljibo/vendor/signal-lame.js']=legacy_lame(desktop)
        entries['signaljibo/licenses/Signal-LAME-LICENSE.txt']=(desktop/'packages/lame/LICENSE').read_bytes()
        entries['signaljibo/licenses/Signal-LAME-acknowledgments.md']=(desktop/'packages/lame/dist/acknowledgments.md').read_bytes()
        if 'microphone' not in manifest['permissions']:
            manifest['permissions'].append('microphone')
    entries["manifest.json"]=json.dumps(manifest,indent=2).encode()
    entries["signaljibo/package.json"]=json.dumps(metadata,indent=2).encode()
    entries['signaljibo/bin/signaljibo-native'] = data
    entries['signaljibo/upstream.json'] = provenance.read_bytes()
    entries['signaljibo/licenses/AGPL-3.0.txt'] = (ROOT / 'native/LICENSE').read_bytes()
    entries['signaljibo/licenses/qrcode-generator-MIT.txt'] = (ROOT / 'licenses/qrcode-generator-MIT.txt').read_bytes()
    entries['signaljibo/licenses/GPL-3.0.txt'] = (ROOT / 'licenses/GPL-3.0.txt').read_bytes()
    entries['signaljibo/licenses/TELEJIBO-NOTICE.txt'] = (ROOT / 'LICENSE.md').read_bytes()
    for file in (ROOT / 'native').rglob('*'):
        if file.is_file() and 'target' not in file.parts:
            entries[f'signaljibo/source/{file.relative_to(ROOT / "native").as_posix()}'] = file.read_bytes()
    if len(entries) > MAX_ENTRIES or sum(map(len, entries.values())) > MAX_EXPANDED:
        raise ValueError('package exceeds BEacon expanded limits')
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = output.with_suffix('.tmp')
    with zipfile.ZipFile(temporary, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name, contents in sorted(entries.items()):
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (0o100755 if name.startswith('signaljibo/bin/') else 0o100644) << 16
            archive.writestr(info, contents)
    if temporary.stat().st_size > MAX_ZIP:
        temporary.unlink()
        raise ValueError('package exceeds BEacon compressed limit')
    temporary.replace(output)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--native', type=Path, required=True)
    parser.add_argument('--provenance', type=Path, required=True)
    parser.add_argument('--release-version',help='SemVer derived from the matching Signal release')
    parser.add_argument('--media', type=Path, help='Verified ARMv7 RingRTC media executable')
    parser.add_argument('--media-license', type=Path, help='Exact WebRTC archive license notice')
    parser.add_argument('--desktop', type=Path, help='Exact Signal Desktop checkout for its LAME voice encoder')
    parser.add_argument('--output', type=Path, default=ROOT / 'dist/SignalJibo-dev.zip')
    args = parser.parse_args()
    package(args.native, args.output, args.provenance, args.media, args.release_version, args.media_license, args.desktop)
