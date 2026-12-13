import json, os, sys, time
# Level 1: answers one signal with its own pid, is idle for a moment, and
# exits. Each call needs a new process, and each process dies with nothing
# running.
sys.stdin.readline()
print(json.dumps({"v": 1, "type": "ready", "maxInflight": 1}), flush=True)
for line in sys.stdin:
    m = json.loads(line)
    if m.get("type") == "ping":
        print(json.dumps({"type": "pong", "n": m.get("n")}), flush=True)
    elif m.get("type") == "signal":
        print(json.dumps({"type": "answer", "re": m["re"], "payload": {"pid": os.getpid()}}), flush=True)
        time.sleep(0.2)
        sys.exit(0)
