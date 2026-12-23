#!/usr/bin/env python3
"""Read the exact libsignal version from a Signal Desktop checkout and stage our native crate."""
import argparse
import json
import re
import shutil
import subprocess
from pathlib import Path

VERSION = re.compile(r'\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?')


def dependency(desktop):
    package = json.loads((desktop / 'package.json').read_text())
    version = package['dependencies']['@signalapp/libsignal-client']
    if not VERSION.fullmatch(version):
        raise ValueError(f'Expected a pinned libsignal version, found {version!r}')
    # Our initial port exercises the same provisioning implementation introduced
    # by the upstream Desktop ProvisioningCipher.
    source = (desktop / 'ts/textsecure/ProvisioningCipher.node.ts').read_text()
    if 'RecvProvisionCiphertextState' not in source:
        raise ValueError('Upstream provisioning implementation has changed; review the port')
    return version


def stage(libsignal, native, desktop):
    manifest = libsignal / 'Cargo.toml'
    original = manifest.read_text()
    marker = 'members = [\n'
    if not original.startswith('[workspace]') or marker not in original:
        raise ValueError('Unexpected libsignal workspace structure')
    destination = libsignal / 'signaljibo-native'
    if destination.exists():
        raise ValueError('Use a fresh libsignal checkout')
    shutil.copytree(native, destination)
    for schema in ("DeviceMessages.proto", "DeviceName.proto", "SignalService.proto", "Groups.proto"):
        shutil.copy2(desktop / "protos" / schema, destination / schema)
    production = json.loads((desktop / "config/production.json").read_text())
    (destination / "trust-roots.json").write_text(json.dumps(production["serverTrustRoots"]))
    (destination / "desktop-version.txt").write_text(json.loads((desktop / "package.json").read_text())["version"])
    (destination / "group-server-params.json").write_text(json.dumps(production["serverPublicParams"]))
    (destination / "cdn-urls.json").write_text(json.dumps([url.rstrip("/") + "/" for url in production["cdn"].values()]))
    manifest.write_text(original.replace(marker, marker + '    "signaljibo-native",\n', 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--desktop', type=Path, required=True)
    parser.add_argument('--libsignal', type=Path)
    parser.add_argument('--native', type=Path, default=Path('native'))
    args = parser.parse_args()
    version = dependency(args.desktop)
    if args.libsignal is not None:
        tag = subprocess.check_output(['git', '-C', str(args.libsignal), 'describe', '--exact-match', '--tags'], text=True).strip()
        if tag != 'v' + version:
            raise ValueError(f'libsignal checkout {tag} does not match Desktop dependency v{version}')
        stage(args.libsignal, args.native, args.desktop)
    print(version)


if __name__ == '__main__':
    main()
