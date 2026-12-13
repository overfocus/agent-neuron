import json, os, sys, threading, time
# Level 1 with a start-up to order: `serve_start.py <ready ms> [marker [gone]]` says
# `ready` after that long. With a marker, the first process (the one that
# finds no such file) makes it and exits 300 ms after its `ready`; with
# `gone`, every later one exits before it says anything. A signal is
# answered with "up" by the program that has a marker, and is quiet otherwise.
marker = sys.argv[2] if len(sys.argv) > 2 else None
if len(sys.argv) > 3 and os.path.exists(marker):
    sys.exit(0)
sys.stdin.readline()
time.sleep(int(sys.argv[1]) / 1000.0)
print(json.dumps({"v": 1, "type": "ready", "maxInflight": 1}), flush=True)
if marker and not os.path.exists(marker):
    open(marker, "w").close()
    threading.Timer(0.3, lambda: os._exit(0)).start()
for line in sys.stdin:
    m = json.loads(line)
    if m.get("type") == "ping":
        print(json.dumps({"type": "pong", "n": m.get("n")}), flush=True)
    elif m.get("type") == "signal":
        reply = {"type": "answer", "re": m["re"], "payload": "up"} if marker else {"type": "quiet", "re": m["re"]}
        print(json.dumps(reply), flush=True)
