import json, os, subprocess, sys, threading, time
# Level 1 or 0: `serve_leaves.py <pids> <life ms>` leaves a child behind that
# ignores SIGTERM, writes the child's pid to the file <pids>, and exits that
# long after its `ready`. Only the SIGKILL of its group ends the child.
child = subprocess.Popen(
    [sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print(flush=True); time.sleep(60)"],
    stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
child.stdout.readline()
with open(sys.argv[1], "a") as f:
    f.write("%d\n" % child.pid)
sys.stdin.readline()
print(json.dumps({"v": 1, "type": "ready", "maxInflight": 1}), flush=True)
time.sleep(int(sys.argv[2]) / 1000.0)
os._exit(0)
