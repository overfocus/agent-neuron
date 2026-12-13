"""A serve that writes a line to the file it is given as it starts and as it ends."""
import json
import sys


def log(what):
    with open(sys.argv[1], "a") as f:
        f.write(what + "\n")


log("start")
for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "hello":
        print(json.dumps({"type": "ready", "v": 1}), flush=True)
    elif msg["type"] == "ping":
        print(json.dumps({"type": "pong", "n": msg["n"]}), flush=True)
    elif msg["type"] == "signal":
        print(json.dumps({"type": "answer", "re": msg["re"], "payload": "here"}), flush=True)
log("end")
