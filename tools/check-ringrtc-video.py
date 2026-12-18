#!/usr/bin/env python3
"""Run RingRTC's native direct-call example with pixels generated in memory.

This check is for a disposable upstream checkout. The unmodified example uses
physical audio devices, so temporarily disable their initialization and playback.
The generated video still travels through RingRTC's native WebRTC stack.
"""
import argparse
from pathlib import Path
import subprocess
import re


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Upstream native video test changed: {old!r}")
    return source.replace(old, new, 1)


def run_test(ringrtc, log, adapter=False):
    direct = ringrtc / "src/rust/src/bin/direct.rs"
    audio = ringrtc / "src/rust/src/webrtc/audio_device_module.rs"
    original_direct = direct.read_text()
    original_audio = audio.read_text()
    modified_direct = replace_once(
        original_direct, "                    set_default_audio_devices(&mut pcf).unwrap();",
        "                    // Generated-video test: do not select physical audio devices.",
    )
    modified_direct = replace_once(
        modified_direct, "CallMediaType::Audio,\n        caller.device_id",
        "CallMediaType::Video,\n        caller.device_id",
    )
    modified_direct = replace_once(
        modified_direct, "        &bad_link,\n        &bad_link,",
        "        &good_link,\n        &good_link,",
    )
    modified_audio = original_audio
    for method, flag in (
        ("init_playout", "attempted_playout_init"),
        ("init_recording", "attempted_recording_init"),
        ("start_playout", "attempted_playout_start"),
        ("start_recording", "attempted_recording_start"),
    ):
        start = modified_audio.index(f"    pub fn {method}(&mut self) -> i32 {{")
        end = modified_audio.index("\n    }", start) + len("\n    }")
        modified_audio = (
            modified_audio[:start]
            + f"    pub fn {method}(&mut self) -> i32 {{\n        self.{flag} = true;\n        0\n    }}"
            + modified_audio[end:]
        )
    try:
        direct.write_text(modified_direct)
        audio.write_text(modified_audio)
        with log.open("w") as output:
            subprocess.run(
                ["cargo", "run", "--locked", "-p", "ringrtc", "--features",
                 "direct,prebuilt_webrtc_sim", "--bin", "direct"],
                cwd=ringrtc, stdout=output, stderr=subprocess.STDOUT, check=True,
                timeout=1800,
            )
        frames = re.findall(r'"callee"\.\d+ received video frame size:\d+x\d+', log.read_text())
        if not frames:
            raise RuntimeError("No generated video frames reached the RingRTC callee")
        print(f"RingRTC native generated-video test passed: {len(frames)} received frames")
        if adapter:
            tools=Path(__file__).resolve().parent
            subprocess.run(["python3",str(tools/"stage-ringrtc-media.py"),"--ringrtc",str(ringrtc)],check=True)
            source=ringrtc/"signaljibo-media/src/main.rs"
            source.write_text(replace_once(source.read_text(),
                "ringrtc::bin::utils::audio::set_default_audio_devices(&mut factory)?;",
                "// Disable physical device selection in the generated-video fixture."))
            subprocess.run(["cargo","build","-p","signaljibo-media","--features","prebuilt"],
                cwd=ringrtc,check=True,timeout=1800)
            subprocess.run(["python3",str(tools/"test-media-adapter.py"),"--binary",
                str(ringrtc/"target/debug/signaljibo-media")],check=True,timeout=90)
            subprocess.run(["python3",str(tools/"test-media-adapter.py"),"--binary",
                str(ringrtc/"target/debug/signaljibo-media"),"--voice"],check=True,timeout=90)
    finally:
        direct.write_text(original_direct)
        audio.write_text(original_audio)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ringrtc", type=Path, required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--adapter",action="store_true")
    args = parser.parse_args()
    run_test(args.ringrtc.resolve(), args.log.resolve(), args.adapter)
