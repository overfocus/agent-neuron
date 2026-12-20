"""A shared serve (SPEC 2.10) whose answer does not name its process, so the trace of a run split over
processes can equal the trace of one process. It logs a line when it starts. One process answers its calls
in turn, so only the copies of two processes can change places: the tests put copies 0 and 1 in one process and
2 and 3 in the other, and copy 2 waits a second, far longer than a busy machine delays the first two (0.1 s was
too close for a macOS runner, issue #110)."""
import json
import sys
import time

state = {}

with open(sys.argv[1], "a") as f:
    f.write("start\n")

print(json.dumps({"v": 1, "type": "ready", "maxInflight": 4}), flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "hello":
        continue
    if msg["type"] == "ping":
        print(json.dumps({"type": "pong", "n": msg["n"]}), flush=True)
    elif msg["type"] == "signal":
        who = msg.get("as")
        state[who] = state.get(who, 0) + 1
        args = msg.get("args") or ["--n", "0"]
        time.sleep(1 if args[1] == "2" else 0)
        answer = {"as": who, "args": args, "calls": state[who]}
        print(json.dumps({"type": "answer", "re": msg["re"], "payload": answer}), flush=True)
