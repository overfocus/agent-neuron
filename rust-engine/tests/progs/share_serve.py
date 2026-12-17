"""A shared serve (SPEC 2.10): one process, a state for each `as` that signals name, and a line in the
file it is given for each `hello` it is sent. Its answer says which process answered, for whom, with what."""
import json
import os
import sys

state = {}


def log(what):
    with open(sys.argv[1], "a") as f:
        f.write(what + "\n")


print(json.dumps({"v": 1, "type": "ready", "maxInflight": 4}), flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "hello":
        log("hello")
    elif msg["type"] == "ping":
        print(json.dumps({"type": "pong", "n": msg["n"]}), flush=True)
    elif msg["type"] == "signal":
        who = msg.get("as")
        state[who] = state.get(who, 0) + 1
        answer = {"pid": os.getpid(), "as": who, "args": msg.get("args"), "calls": state[who], "argv": sys.argv[1:]}
        print(json.dumps({"type": "answer", "re": msg["re"], "payload": answer}), flush=True)
