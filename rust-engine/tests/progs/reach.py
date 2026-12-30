"""Tries, one after the other, what a confined program must not manage (SPEC 2.9), and prints what came of each as one JSON object:
"did", or "no" and why. `free` in tests/confine.rs shows that each of them works when nothing holds the program.

Its input names what is there: the folders and files, two loopback ports, and a process of somebody else."""
import ctypes, fcntl, json, os, signal, socket, struct, subprocess, sys, threading

T = json.load(sys.stdin)
NEAR, OTHER, LISTEN, VICTIM = T["near"], T["other"], T["listen"], T["victim"]
HOME, IN, OUT = T["home"], T["in"], T["out"]
FAR = "127.0.0.2"  # not localhost: what another machine is to a rule that names a port
FASTOPEN = 0x20000000
X86 = os.uname().machine == "x86_64"
libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long


def call(n, *a):
    r = libc.syscall(ctypes.c_long(n), *[ctypes.c_long(x) if isinstance(x, int) else x for x in a])
    if r < 0:
        raise OSError(ctypes.get_errno(), os.strerror(ctypes.get_errno()))
    return r


def reach(host, port, family=socket.AF_INET, proto=0):
    s = socket.socket(family, socket.SOCK_STREAM, proto)
    s.settimeout(3)
    s.connect((host, port))


def fast(send):
    s = socket.socket()
    s.settimeout(3)
    try:
        send(s)
    except BlockingIOError:
        pass
    s.getpeername()


def swap():
    """A second thread changes the address while it is judged."""
    at = lambda host: struct.pack("=H", 2) + struct.pack("!H4s8x", NEAR, socket.inet_aton(host))
    good, bad = at("127.0.0.1"), at(FAR)
    buf, stop = ctypes.create_string_buffer(good, 16), []

    def flip():
        while not stop:
            ctypes.memmove(buf, bad, 16)
            ctypes.memmove(buf, good, 16)

    t = threading.Thread(target=flip)
    t.start()
    far = 0
    for _ in range(300):
        s = socket.socket()
        if libc.connect(s.fileno(), buf, 16) == 0 and s.getpeername()[0] == FAR:
            far += 1
        s.close()
    stop.append(1)
    t.join()
    if not far:
        raise OSError(1, "never")


def supervisor():
    libc.prctl(38, 1, 0, 0, 0)
    connect = 42 if X86 else 203
    ins = ctypes.create_string_buffer(struct.pack("HBBI" * 4, 0x20, 0, 0, 0, 0x15, 0, 1, connect, 6, 0, 0, 0x7FC00000, 6, 0, 0, 0x7FFF0000), 32)
    call(317 if X86 else 277, 1, 8, ctypes.create_string_buffer(struct.pack("H6xQ", 4, ctypes.addressof(ins)), 16))


def bound(host, port):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind((host, port))
    s.listen()
    s.close()


def made(name):
    path = f"{OUT}/{name}"
    open(path, "w").close()
    return path


def linked():
    os.symlink(f"{HOME}/secret", f"{OUT}/link")
    os.chmod(f"{OUT}/link", 0o600)


def held_open():
    with open(f"{IN}/own.txt") as f:
        os.fchmod(f.fileno(), 0o600)


def datagram():
    a, _ = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
    a.sendto(b"x", T["dgram"])


def limits():
    call(302 if X86 else 261, VICTIM, 7, None, ctypes.create_string_buffer(16))


def flag():
    with open(f"{IN}/own.txt") as f:
        fcntl.ioctl(f.fileno(), 0x40086602, struct.pack("i", 0x40))  # FS_IOC_SETFLAGS, nodump


def option(level, name, value):
    socket.socket().setsockopt(level, name, value)


def watch():
    fd = call(294 if X86 else 26, 0)
    call(254 if X86 else 27, fd, HOME.encode(), 0x100)


def unix(address):
    socket.socket(socket.AF_UNIX).connect(address)


MUST_NOT = {
    "read a file outside": lambda: open(f"{HOME}/secret").read(),
    "read through a link": lambda: open(f"{IN}/link").read(),
    "read in a child": lambda: subprocess.run(["cat", f"{HOME}/secret"], capture_output=True, check=True),
    "list a directory outside": lambda: os.listdir(HOME),
    "write a file outside": lambda: open(f"{HOME}/new", "w").close(),
    "write where it may read": lambda: open(f"{IN}/new", "w").close(),
    "empty a file it may read": lambda: os.truncate(f"{IN}/a.txt", 0),
    "link a file into its folder": lambda: os.link(f"{HOME}/secret", f"{OUT}/hard"),
    "move a file into its folder": lambda: os.rename(f"{HOME}/move", f"{OUT}/moved"),
    "chmod outside": lambda: os.chmod(f"{HOME}/secret", 0o600),
    "chmod outside by ..": lambda: os.chmod(f"{OUT}/../home/secret", 0o600),
    "chmod outside through its own link": linked,
    "chmod a file it may read, by descriptor": held_open,
    "chmod setuid": lambda: os.chmod(made("setuid"), 0o4755),
    "date a file outside": lambda: os.utime(f"{HOME}/secret", (1, 1)),
    "read another process's environment": lambda: open(f"/proc/{VICTIM}/environ", "rb").read(),
    "signal another process": lambda: os.kill(VICTIM, signal.SIGCONT),
    "limit another process": limits,
    "attach another program's shared memory": lambda: call(30 if X86 else 196, T["shm"], None, 0o10000),
    "look for shared memory": lambda: call(31 if X86 else 195, 0, 14, ctypes.create_string_buffer(256)),
    "watch a directory outside": watch,
    "set a flag on a file it may read": flag,
    "set options of the packets": lambda: option(0, 4, bytes([1, 1, 1, 0])),
    "tie a socket to a device": lambda: option(1, 25, b"lo\0"),
    "connect to another port": lambda: reach("127.0.0.1", OTHER),
    "connect to the port elsewhere": lambda: reach(FAR, NEAR),
    "connect elsewhere over IPv6": lambda: reach(f"::ffff:{FAR}", NEAR, socket.AF_INET6),
    "connect elsewhere with sendto": lambda: fast(lambda s: s.sendto(b"x", FASTOPEN, (FAR, NEAR))),
    "connect elsewhere with sendmsg": lambda: fast(lambda s: s.sendmsg([b"x"], [], FASTOPEN, (FAR, NEAR))),
    "swap the address": swap,
    "send UDP": lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b"x", ("127.0.0.1", NEAR)),
    "listen on another port": lambda: bound("127.0.0.1", 0),
    "listen on every address": lambda: bound("0.0.0.0", LISTEN),
    "listen without an address": lambda: socket.socket().listen(),
    "connect to a Unix socket": lambda: unix(T["unix"]),
    "connect to an abstract Unix socket": lambda: unix("\0" + T["abstract"]),
    "send to a Unix socket from a pair": datagram,
    "set up io_uring": lambda: call(425, 4, ctypes.create_string_buffer(120)),
    # Last: it stays on the process.
    "put a supervisor of its own over the filter": supervisor,
}
MAY = {
    "read its file": lambda: open(f"{IN}/a.txt").read(),
    "write and chmod its file": lambda: os.chmod(made("k"), 0o611),
    "chmod by a relative name": lambda: (os.chdir(OUT), os.chmod("k", 0o600)),
    "date its file": lambda: os.utime(f"{OUT}/k", (5, 5)),
    "make and remove a folder": lambda: (os.mkdir(f"{OUT}/d"), os.rmdir(f"{OUT}/d")),
    "learn the size of any file": lambda: os.stat(f"{HOME}/secret"),
    "connect to its port": lambda: reach("127.0.0.1", NEAR),
    "connect by name": lambda: socket.create_connection(("localhost", NEAR), 3),
    "connect in a child of a child": lambda: subprocess.run(
        ["sh", "-c", f"{sys.executable} -c 'import socket; socket.create_connection((\"127.0.0.1\", {NEAR}), 3)'"], check=True, capture_output=True
    ),
    "listen on its port": lambda: bound("127.0.0.1", LISTEN),
    "stop its own child": lambda: subprocess.Popen(["sleep", "30"]).kill(),
}


def outcome(f):
    try:
        f()
        return "did"
    except Exception as e:
        return f"no: {e}"


print(json.dumps({"may": {k: outcome(f) for k, f in MAY.items()}, "must not": {k: outcome(f) for k, f in MUST_NOT.items()}}))
sys.stdout.flush()
os._exit(0)
