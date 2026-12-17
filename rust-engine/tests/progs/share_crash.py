"""A shared serve (SPEC 2.10) that dies when it is asked for the entry `x`, to show that the processes of a
split file are independent. It logs a line when it starts."""
import json
import os
import sys

with open(sys.argv[1], "a") as f:
    f.write("start\n")

print(json.dumps({"v": 1, "type": "ready", "maxInflight": 2}), flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "ping":
        print(json.dumps({"type": "pong", "n": msg["n"]}), flush=True)
    elif msg["type"] == "signal":
        if msg.get("as") == "x":
            os._exit(3)
        print(json.dumps({"type": "answer", "re": msg["re"], "payload": {"as": msg.get("as")}}), flush=True)
