"""A link to a port that can go bad: `bad_link.py <port>` prints its own port.

A line on stdin sets how it is from then on: `up`; `down`, every connection is
cut and a new one gets no reply at all, not even a refusal; `flap`, every new
connection is cut 400 ms after it opens.
"""
import select
import socket
import sys
import threading
import time

to = int(sys.argv[1])
state = "up"
pairs = []


def cut(pair):
    for s in pair:
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def pump(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    cut((a, b))


def accept():
    while True:
        if state == "down" or not select.select([listener], [], [], 0.02)[0] or state == "down":
            time.sleep(0.01)
            continue
        a, _ = listener.accept()
        try:
            b = socket.create_connection(("127.0.0.1", to))
        except OSError:
            a.close()
            continue
        pairs.append((a, b))
        threading.Thread(target=pump, args=(a, b), daemon=True).start()
        threading.Thread(target=pump, args=(b, a), daemon=True).start()
        if state == "flap":
            threading.Timer(0.4, cut, [(a, b)]).start()


listener = socket.socket()
listener.bind(("127.0.0.1", 0))
listener.listen(1)
print(listener.getsockname()[1], flush=True)
threading.Thread(target=accept, daemon=True).start()
fill = []
for line in sys.stdin:
    state = line.strip()
    if state == "down":
        # A full backlog: the system drops what else tries to connect.
        time.sleep(0.2)
        for _ in range(4):
            s = socket.socket()
            s.setblocking(False)
            s.connect_ex(listener.getsockname())
            fill.append(s)
    if state != "up":
        while pairs:
            cut(pairs.pop())
    else:
        while fill:
            fill.pop().close()
