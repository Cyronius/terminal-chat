# Records a real session of `a` in a sandbox, on Linux, 2026-12-28. record.py <a> <model port> <steps.json> > session.json
import fcntl, json, os, pty, random, re, select, socket, struct, subprocess, sys, tempfile, termios, threading, time
exe, port, steps = os.path.abspath(sys.argv[1]), int(sys.argv[2]), json.load(open(sys.argv[3]))
COLS, ROWS = 80, 24
PROMPT = "~/shop $ "

def pipe(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
    except OSError: pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass

def forward(server, connect):
    while True:
        a, _ = server.accept(); b = connect()
        for x, y in ((a, b), (b, a)): threading.Thread(target=pipe, args=(x, y), daemon=True).start()

# The sandbox has its own network, so the model is reachable only through this socket file.
INSIDE = '''
import os, socket, subprocess, sys, threading
sys.path.insert(0, "/tmp/box"); from forward import forward
s = socket.create_server(("127.0.0.1", %d))
def c(): x = socket.socket(socket.AF_UNIX); x.connect("/tmp/box/model"); return x
threading.Thread(target=forward, args=(s, c), daemon=True).start()
subprocess.Popen(["python3", "-m", "http.server", "8000"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
sys.exit(subprocess.call(["/tmp/box/a"]))
''' % port

with tempfile.TemporaryDirectory() as t:
    for p in ("home/shop", "cfg", "box"): os.makedirs(f"{t}/{p}")
    src = open(__file__).read()
    open(f"{t}/box/forward.py", "w").write("import socket, threading\n" + src[src.index("def pipe"):src.index("# The sandbox")])
    open(f"{t}/box/inside.py", "w").write(INSIDE)
    open(f"{t}/home/shop/index.html", "w").write("<h1>Shop</h1>\n")
    open(f"{t}/home/.bashrc", "w").write(f"PS1='\\[\\e[90m\\]{PROMPT[:-2]}\\[\\e[0m\\]$ '\nHISTFILE=\nbind 'set enable-bracketed-paste off'\n")
    open(f"{t}/cfg/config.toml", "w").write(f'last = "ornith-1.5-9b"\nstartup = false\n[profiles."ornith-1.5-9b"]\nurl = "http://127.0.0.1:{port}/v1"\nmodel = "ornith"\nstart = ["llama-server"]\n')
    s = socket.socket(socket.AF_UNIX); s.bind(f"{t}/box/model"); s.listen()
    threading.Thread(target=forward, args=(s, lambda: socket.create_connection(("127.0.0.1", port))), daemon=True).start()
    box = ["bwrap", "--unshare-pid", "--unshare-net", "--unshare-uts", "--hostname", "shop", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/run", "--tmpfs", "/home",
           "--bind", f"{t}/box", "/tmp/box", "--bind", f"{t}/cfg", "/tmp/cfg", "--ro-bind", exe, "/tmp/box/a", "--bind", f"{t}/home", "/home/you", "--chdir", "/home/you/shop", "--die-with-parent"]
    env = {"PATH": "/usr/bin:/bin:/tmp/box", "HOME": "/home/you", "USER": "you", "LANG": "C.UTF-8", "TERM": "xterm-256color", "COLORTERM": "truecolor", "SHELL": "/usr/bin/bash", "A_CONFIG_DIR": "/tmp/cfg", "PYTHON_COLORS": "0"}
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
    child = subprocess.Popen(box + ["python3", "/tmp/box/inside.py"], stdin=slave, stdout=slave, stderr=slave, env=env, start_new_session=True, preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
    os.close(slave)
    start, log = time.time(), []
    def pump(seconds):
        end = time.time() + seconds
        while (left := end - time.time()) > 0:
            if select.select([master], [], [], left)[0]:
                try: d = os.read(master, 65536)
                except OSError: return
                log.append([round(time.time() - start, 3), d.decode("latin-1")])
    def quiet(seconds, limit=90):
        end = time.time() + limit
        while time.time() < end:
            n = len(log); pump(seconds)
            if len(log) == n: return
        sys.exit("The session did not become quiet")
    marks, rnd = [], random.Random(4)
    quiet(1.5)
    for step in steps:
        marks.append([round(time.time() - start, 3), step.get("name", "")])
        until, n, end = re.compile(step["until"], re.S), len(log), time.time() + step.get("limit", 8)
        for ch in step["keys"]:
            os.write(master, ch.encode()); pump(rnd.uniform(.05, .13))
        while not until.search(re.sub(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\].*?\x07", "", "".join(x[1] for x in log[n:]))):
            if time.time() > end or child.poll() is not None: json.dump({"log": log, "marks": marks, "failed": step}, sys.stdout); sys.exit("A step did not finish: " + str(step))
            pump(.1)
        quiet(.6); pump(step.get("rest", 0))
    marks.append([round(time.time() - start, 3), "end"])
    child.kill()
    json.dump({"cols": COLS, "rows": ROWS, "log": log, "marks": marks}, sys.stdout)
