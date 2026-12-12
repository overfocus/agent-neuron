import json, sys
# Level 1 that writes a byte that is not UTF-8 (0xff): in its ready line when
# the first argument is "ready", else in the answer to the payload "bad". Any
# other payload is answered in UTF-8 beyond ASCII.
out = sys.stdout.buffer
for line in sys.stdin:
    m = json.loads(line)
    if m["type"] == "hello":
        note = b"\xff" if sys.argv[1:] == ["ready"] else b""
        out.write(b'{"type":"ready","v":1,"note":"%s"}\n' % note)
    elif m["type"] == "signal":
        text = b"\xff" if m["payload"] == "bad" else "é".encode()
        out.write(b'{"type":"answer","re":%d,"payload":"%s"}\n' % (m["re"], text))
    out.flush()
