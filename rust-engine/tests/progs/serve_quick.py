import json, sys
# Level 1 at its plainest: one call at a time, each answered quiet at once.
# For a burst far bigger than the slots, so the calls queue (3.2).
sys.stdin.readline()
print(json.dumps({"v": 1, "type": "ready", "maxInflight": 1}), flush=True)
for line in sys.stdin:
    try:
        m = json.loads(line)
    except Exception:
        continue
    if m.get("type") == "ping":
        print(json.dumps({"type": "pong", "n": m.get("n")}), flush=True)
    elif "re" in m:
        print(json.dumps({"type": "quiet", "re": m["re"]}), flush=True)
