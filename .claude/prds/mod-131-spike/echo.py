import os, socket, sys, threading
p = sys.argv[1]
if os.path.exists(p):
    os.unlink(p)
s = socket.socket(socket.AF_UNIX)
s.bind(p)
os.chmod(p, 0o600)
s.listen(8)
def h(c):
    d = c.recv(4096)
    c.sendall(b"echo:" + d)
    c.close()
while True:
    c, _ = s.accept()
    threading.Thread(target=h, args=(c,), daemon=True).start()
