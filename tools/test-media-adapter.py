#!/usr/bin/env python3
"""Connect two actual RingRTC media helper processes with synthetic signaling."""
import argparse
import base64
import json
from pathlib import Path
import queue
import subprocess
import threading
import time


def run(binary, video=True):
    events = queue.Queue()
    peers = {
        name: subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, text=True, bufsize=1)
        for name in ("alice", "bob")
    }

    def read(name, process):
        for line in process.stdout:
            events.put((name, json.loads(line)))

    def send(name, message):
        process = peers[name]
        process.stdin.write(json.dumps(message) + "\n")
        process.stdin.flush()

    for name, process in peers.items():
        threading.Thread(target=read, args=(name, process), daemon=True).start()
    keys = {name: base64.b64encode(bytes([index]) * 33).decode()
            for index, name in enumerate(peers, 1)}
    try:
        for name in peers:
            send(name, {"command": "setup", "device": 2, "relays": [], "hideIp": False, "video": video})
        ready = set()
        deadline = time.monotonic() + 15
        while len(ready) != 2 and time.monotonic() < deadline:
            name, event = events.get(timeout=10)
            if event["event"] == "ready":
                ready.add(name)
        if len(ready) != 2:
            raise RuntimeError("Media helpers did not start")
        send("alice", {"command": "start", "peer": "bob", "id": "42", "video": video})
        connected, received = set(), set()
        deadline = time.monotonic() + 25
        next_frame = 0
        color = base64.b64encode(bytes([100]) * (320 * 240) + bytes([128]) * (320 * 240 // 2)).decode()
        while time.monotonic() < deadline and (len(received) < 2 if video else len(connected) < 2):
            try:
                source, event = events.get(timeout=0.05)
            except queue.Empty:
                if any(process.poll() is not None for process in peers.values()):
                    raise RuntimeError("Media helper exited during call")
            else:
                kind = event["event"]
                if kind == "signal":
                    if event["kind"]=="offer" and event["video"] != video:
                        raise RuntimeError("Incorrect call media type")
                    target = event["peer"]
                    send(target, dict(event, command="receive", peer=source, senderDevice=2,
                                      remoteIdentity=keys[source], localIdentity=keys[target], age=0))
                    send(source, {"command": "sent", "id": event["id"], "ok": True})
                elif kind == "state":
                    print(source, event["state"], flush=True)
                    if event["state"] == "connected":
                        connected.add(source)
                elif kind == "frame":
                    if event["width"] != 320 or event["height"] != 240:
                        raise RuntimeError("Incorrect media frame dimensions")
                    received.add(source)
                elif kind == "error":
                    raise RuntimeError(event["message"])
            if video and len(connected) == 2 and time.monotonic() >= next_frame:
                for name in peers:
                    send(name, {"command": "frame", "width": 320, "height": 240, "data": color})
                next_frame = time.monotonic() + 0.05
        if video:
            if received != set(peers):
                raise RuntimeError(f"Only {sorted(received)} received native video")
            print("Two-way generated video reached both RingRTC media adapters", flush=True)
        elif connected != set(peers):
            raise RuntimeError("Voice-only peers did not connect")
        else:
            print("Voice-only RingRTC peers connected", flush=True)
        controls = ['microphone', 'camera'] if video else ['microphone']
        for control in controls:
            for enabled in (False, True):
                send("alice", {"command": control, "enabled": enabled})
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    source, event = events.get(timeout=5)
                    if event["event"] == "error":
                        raise RuntimeError(event["message"])
                    if source == "alice" and event["event"] == "control":
                        if event["kind"] != control or event["enabled"] != enabled:
                            raise RuntimeError("Unexpected call control acknowledgement")
                        break
                else:
                    raise RuntimeError(f"{control} control timed out")
        print("RingRTC media controls acknowledged", flush=True)
    finally:
        for name, process in peers.items():
            if process.poll() is None:
                try:
                    send(name, {"command": "close"})
                    process.wait(timeout=5)
                except (BrokenPipeError, subprocess.TimeoutExpired):
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--voice", action="store_true")
    args = parser.parse_args()
    run(args.binary.resolve(), not args.voice)
