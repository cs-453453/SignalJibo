#!/usr/bin/env python3
"""Stage the SignalJibo media adapter into an exact RingRTC checkout."""
import argparse
from pathlib import Path
import shutil

if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ringrtc", type=Path, required=True)
    args=parser.parse_args()
    manifest=args.ringrtc/"Cargo.toml"
    original=manifest.read_text()
    marker='members = [\n'
    if original.count(marker)!=2 or '  "signaljibo-media",' in original:
        raise ValueError("Unexpected RingRTC workspace")
    shutil.copytree(Path(__file__).resolve().parents[1]/"media-native",args.ringrtc/"signaljibo-media")
    manifest.write_text(original.replace(marker,marker+'  "signaljibo-media",\n',1))
