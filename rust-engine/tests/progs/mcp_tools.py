"""An MCP server with a few tools, on stdio (no argument) or Streamable HTTP (`http <mode>`, its port on stdout).
Over TLS with the certificate and key in the file TLS_CERT. What reaches it goes to the file named by MCP_LOG, a line each. Modes: json, sse, forgets (its session, once)."""
import json
import os
import ssl
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TOOLS = ["echo", "fails", "slow", "dies"]


def log(line):
    if os.environ.get("MCP_LOG"):
        with open(os.environ["MCP_LOG"], "a") as f:
            f.write(line + "\n")


def text(t, **more):
    return {"content": [{"type": "text", "text": t}], **more}


def reply(m):
    """The answer to a message, or None for a notification."""
    method, params = m.get("method"), m.get("params", {})
    log(f"{method} {params.get('name', '')}".strip())
    if "id" not in m:
        return None
    if method == "initialize":
        r = {"protocolVersion": params["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "0"}}
    elif method == "tools/list":  # two pages
        r = {"tools": [{"name": t} for t in TOOLS[2:]]} if params.get("cursor") else {"tools": [{"name": t} for t in TOOLS[:2]], "nextCursor": "2"}
    elif params["name"] == "echo":
        r = text(json.dumps(params["arguments"]))
    elif params["name"] == "fails":
        r = text("no such note", isError=True)
    else:
        if params["name"] == "dies":
            log("died")
            os._exit(3)
        time.sleep(3)
        r = text("late")
    return {"jsonrpc": "2.0", "id": m["id"], "result": r}


class Http(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    forgets = False

    def log_message(self, *_):
        pass

    def send(self, status, body=b"", **headers):
        self.send_response(status)
        for k, v in headers.items():
            self.send_header(k.replace("_", "-"), v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_DELETE(self):
        log("DELETE " + self.headers.get("Mcp-Session-Id", "none"))
        self.send(200)

    def do_POST(self):
        m = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.headers.get("Authorization") != "Bearer k-1":
            return self.send(401, b"no key")
        if self.path.endswith("/moved"):
            return self.send(307, Location="/mcp")
        if m["method"] != "initialize" and self.headers.get("Mcp-Session-Id") != "s-1":
            return self.send(400, b"no session")
        if m["method"] == "tools/call" and Http.forgets:
            Http.forgets = False
            log("forgot")
            return self.send(404, b"no such session")
        if m["method"] == "tools/call" and m["params"]["name"] == "dies":
            log("tools/call dies")
            self.close_connection = True
            return self.connection.shutdown(2)
        r = reply(m)
        if r is None:
            return self.send(202)
        if MODE != "sse":
            return self.send(200, json.dumps(r).encode(), Content_Type="application/json", Mcp_Session_Id="s-1")
        # Something else first, then the answer, in chunks that do not fall on the lines; the stream stays open.
        said = [{"jsonrpc": "2.0", "method": "notifications/message", "params": {}}, r]
        body = b": hello\n\n" + b"".join(b"event: message\r\ndata: " + json.dumps(x).encode() + b"\r\n\r\n" for x in said)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Mcp-Session-Id", "s-1")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        for i in range(0, len(body), 50):
            part = body[i : i + 50]
            self.wfile.write(f"{len(part):x}\r\n".encode() + part + b"\r\n")
            self.wfile.flush()
        time.sleep(0.2)
        self.close_connection = True


if len(sys.argv) > 1:
    MODE = sys.argv[2]
    Http.forgets = MODE == "forgets"
    server = ThreadingHTTPServer(("127.0.0.1", 0), Http)
    if os.environ.get("TLS_CERT"):
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(os.environ["TLS_CERT"])
        server.socket = tls.wrap_socket(server.socket, server_side=True)
    print(server.server_address[1], flush=True)
    server.serve_forever()
print("a line that is not JSON", flush=True)
for line in sys.stdin:
    r = reply(json.loads(line))
    if r:
        print(json.dumps(r), flush=True)
