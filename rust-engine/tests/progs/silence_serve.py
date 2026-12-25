"""A serve that works without reading its input (SPEC 2.4, `silence`). The payload says for how long, and
whether it writes a message now and then meanwhile: {"ms": 1500, "says": true}."""
import json
import sys
import time

print(json.dumps({"v": 1, "type": "ready"}), flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "ping":
        print(json.dumps({"type": "pong", "n": msg["n"]}), flush=True)
    elif msg["type"] == "signal":
        end = time.monotonic() + msg["payload"]["ms"] / 1000
        while time.monotonic() < end:
            time.sleep(0.1)
            if msg["payload"]["says"]:
                print(json.dumps({"type": "working"}), flush=True)
        print(json.dumps({"type": "answer", "re": msg["re"], "payload": {"done": True}}), flush=True)
