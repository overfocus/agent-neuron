"""The cloud trial: at most 3 machines, one after the other, of 3, 5 and 3 minutes at most. It asks nothing and prints what it sees."""
import json, os, signal, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
ENGINE = os.environ.get("NEURON_ENGINE", os.path.join(HERE, "../../rust-engine/target/release/neuron-engine"))
MINE = os.environ.get("FLY_TRIAL", os.path.expanduser("~/.fly-trial"))
FLY = dict(os.environ, FLY_APP=open(f"{MINE}/app").read().strip(), FLY_API_TOKEN=open(f"{MINE}/token").read().strip(), FLY_SEND_METRICS="0", FLY_NO_UPDATE_CHECK="1")
T0 = time.time()
def say(*a): print(f"[{time.time() - T0:5.0f} s]", *a, flush=True)
def machines():
    r = subprocess.run(["fly", "machine", "list", "--json"], env=FLY, capture_output=True, text=True, timeout=60)
    if r.returncode: raise RuntimeError("Fly did not list: " + r.stderr[-300:])
    return [(m["id"], m["name"], m["state"]) for m in json.loads(r.stdout or "[]") if m["state"] != "destroyed"]
def part(what, env): return subprocess.run(["./fly.sh", what], cwd=HERE, env=env, capture_output=True, text=True, timeout=180)
def gone(by):
    while time.time() < by:
        if not machines(): return True
        time.sleep(5)
    return False

def link():
    """Does `fly ssh console` carry bytes both ways, unchanged, and stay open while nothing is said?"""
    env = dict(os.environ, NEURON_MACHINE="neuron-link", NEURON_MACHINE_UNTIL=str(int(time.time()) + 180))
    r = part("start", env)
    if r.returncode: say("start failed:", r.stderr[-800:]); return False
    at = r.stdout.split()[-1]
    say("a machine is up:", at)
    try:
        for _ in range(10):
            p = subprocess.Popen(["fly", "ssh", "console", "-q", "--pty=false", "--machine", at, "-C", "cat"], env=FLY, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            guard = subprocess.Popen(["sh", "-c", f"sleep 100; kill {p.pid} 2>/dev/null"])
            try:
                p.stdin.write(b"hello\n"); p.stdin.flush()
                first = p.stdout.read(6)
            except BrokenPipeError: first = b""
            if first == b"hello\n": break
            p.kill(); guard.kill(); say("not yet:", first, p.stderr.read()[-300:]); time.sleep(3)
        else: return False
        data = bytes(range(256)) * 1024
        import threading
        threading.Thread(target=lambda: (p.stdin.write(data), p.stdin.flush())).start()
        same = p.stdout.read(len(data)) == data
        say("256 KB of every byte there and back, unchanged:", same)
        time.sleep(40)
        t = time.time(); p.stdin.write(b"still\n"); p.stdin.flush(); alive = p.stdout.read(6) == b"still\n"
        say(f"after 40 quiet seconds it answers: {alive}, in {(time.time() - t) * 1000:.0f} ms")
        p.stdin.close()
        try: p.wait(15); say("it ends when its input ends: yes")
        except subprocess.TimeoutExpired: say("it ends when its input ends: NO")
        p.kill(); guard.kill()
        return same and alive
    finally:
        say("stop says", part("stop", env).returncode, "and Fly lists", machines())

def run():
    """A whole run: started, used, stopped."""
    r = subprocess.run([ENGINE, "run", "machines.network.json", "--inputs", "machines.inputs.jsonl", "--peers", "fly.peers.json", "--start-machines"], cwd=HERE, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=900)
    print(r.stdout); say("the run ended with", r.returncode, "and Fly lists", machines())
    return r.returncode == 0 and r.stdout.count("Linux works") == 1 and not machines()

def killed():
    """The engine is killed in the middle. Nobody is left to stop the machine: does it go by itself?"""
    with tempfile.TemporaryDirectory(dir=HERE, prefix=".trial-") as d:
        put = lambda f, v: open(f"{d}/{f}", "w").write(v if isinstance(v, str) else json.dumps(v))
        put("n.json", {"version": "1.0", "name": "slow", "neurons": [{"id": "s", "source": True}, {"id": "there", "run": ["sleep", "170"], "timeout": 175000}], "links": [{"from": "s", "to": "there"}]})
        put("i.jsonl", '{"at": 0, "source": "s", "payload": 1}\n')
        sh = lambda w: ["sh", "-c", f"cd '{HERE}' && exec ./fly.sh {w}"]
        put("p.json", {"version": 0, "peers": [{"name": "box", "start": sh("start"), "stop": sh("stop"), "atMost": 180000, "through": sh("through")}], "placement": {"there": "box"}})
        log = open(f"{d}/log", "w+")
        began = time.time()
        p = subprocess.Popen([ENGINE, "run", f"{d}/n.json", "--inputs", f"{d}/i.jsonl", "--peers", f"{d}/p.json", "--start-machines"], stdout=log, stderr=log)
        while "ready after" not in open(f"{d}/log").read() and p.poll() is None and time.time() < began + 170: time.sleep(1)
        time.sleep(3); p.send_signal(signal.SIGKILL); p.wait()
        print(open(f"{d}/log").read()); say("the engine is killed, and Fly lists", there := machines())
        away = gone(began + 180 + 60)
        say(f"{time.time() - began:.0f} s after the start, with 180 allowed, Fly lists", machines())
        r = subprocess.run([ENGINE, "peers", "stop", f"{d}/p.json"], capture_output=True, text=True, timeout=400)
        print(r.stdout + r.stderr); say("peers stop ended with", r.returncode)
        return bool(there) and away and r.returncode == 0

ok = {}
try:
    if machines(): sys.exit("The app has machines already: look at them first.")
    for part_of in (link, run, killed):
        say("==", part_of.__doc__); ok[part_of.__name__] = part_of()
        if not ok[part_of.__name__]: break
finally:
    for id, name, _ in machines():
        if name.startswith("neuron-"): subprocess.run(["fly", "machine", "destroy", "--force", id], env=FLY)
    time.sleep(3); say("At the end Fly lists", machines()); say(ok)
sys.exit(0 if len(ok) == 3 and all(ok.values()) else 1)
