# Sends six pieces of text, one each 0.2 s, like a model server. 2026-12-30
import http.server,time
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(s):
        s.rfile.read(int(s.headers.get('content-length',0))); s.send_response(200); s.send_header('Content-Type','text/event-stream'); s.end_headers()
        for i in range(6): s.wfile.write(b'data: piece %d\n\n'%i); s.wfile.flush(); time.sleep(.2)
    def log_message(s,*a): pass
http.server.ThreadingHTTPServer(('127.0.0.1',18433),H).serve_forever()
