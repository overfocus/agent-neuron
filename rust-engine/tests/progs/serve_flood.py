import json, os, sys, time
# Level 1 that says `ready`, writes its pid to the file given, and then writes
# long lines nobody asked for, for as long as its stdout takes them. It does
# not look at its stdin, so only a signal or a closed stdout ends it.
with open(sys.argv[1], "w") as f:
    f.write(str(os.getpid()))
print(json.dumps({"v": 1, "type": "ready", "maxInflight": 1}), flush=True)
while True:
    print("x" * 100000, flush=True)
    time.sleep(0.01)
