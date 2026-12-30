"""Example of a Verso HTTP tool. Run it next to the server: python3 service.py

It takes the input in any of the manifest's `encoding` ways: JSON (the default), a form or query parameters."""
import html
import http.server
import json
import urllib.parse


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):  # "encoding": "query"
        query = urllib.parse.urlsplit(self.path).query
        self.answer({k: v[0] for k, v in urllib.parse.parse_qs(query).items()}, "query")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if self.headers["Content-Type"] == "application/x-www-form-urlencoded":  # "encoding": "form"
            self.answer({k: v[0] for k, v in urllib.parse.parse_qs(raw.decode()).items()}, "form")
        else:
            self.answer(json.loads(raw), "json")

    def answer(self, data, via):
        text = f"Hello, {data['name']}!"
        if data.get("format") == "svg":  # not JSON: the server will save the response as a file
            kind = "image/svg+xml"
            body = (f'<svg xmlns="http://www.w3.org/2000/svg" width="400" height="80">'
                    f'<text x="20" y="50" font-size="28">{html.escape(text)}</text></svg>')
        else:  # JSON: becomes the result field
            kind, body = "application/json", json.dumps({"greeting": text, "via": via})
        body = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


http.server.ThreadingHTTPServer(("127.0.0.1", 8791), Handler).serve_forever()
