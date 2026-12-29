#!/usr/bin/env python3
"""Runs a command with a network for a simulated board, which needs QEMU but no root.

    tools/simnet.py [--www DIR] [--forward PORT:PORT] tools/board.py \\
        --sim 'target/soc/sim/Vsoc --net {net}' ...

`{net}` in the command becomes the name of the sockets that lead there. The network is
that of QEMU's "user" back end, here without a machine: its DHCP server gives the board
10.0.2.15, and it can reach what this machine can, and this machine itself as 10.0.2.2.
Nothing reaches the board but through --forward, which leads from a port of this machine's
to one of the board's. An HTTP server on --port has the files in DIR and takes others with
PUT, for as long as the command runs.
"""
import argparse
import functools
import http.server
import subprocess
import sys
import tempfile
import threading


class Files(http.server.SimpleHTTPRequestHandler):
    def do_PUT(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        with open(self.translate_path(self.path), "wb") as file:
            file.write(data)
        self.send_response(201)
        self.end_headers()

    def log_message(self, *args):
        pass


def start(net, forwards, record=None):
    """QEMU, for a board with `--net net`. The forwards are as on the command line. All frames go into the
    file `record` too, in the format of tcpdump. It is ready, or has ended, as it does if something else
    has one of the ports."""
    recorder = ["-object", f"filter-dump,id=record,netdev=user,file={record}"] if record else []
    forwards = "".join(",hostfwd=tcp:127.0.0.1:{}-:{}".format(*f.split(":")) for f in forwards)
    qemu = subprocess.Popen([
        "qemu-system-riscv64", "-machine", "none", "-display", "none", "-monitor", "none", "-qmp", "stdio",
        "-netdev", f"user,id=user{forwards}",
        "-netdev", f"dgram,id=board,local.type=unix,local.path={net}.host,"
                   f"remote.type=unix,remote.path={net}.board",
        "-netdev", "hubport,id=port0,hubid=0,netdev=user",
        "-netdev", "hubport,id=port1,hubid=0,netdev=board", *recorder],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    # It answers a command only once all of the above is there.
    try:
        qemu.stdin.write(b'{"execute": "qmp_capabilities"}\n')
        qemu.stdin.flush()
    except BrokenPipeError:
        pass
    if not any(b'"return"' in line for line in qemu.stdout):
        qemu.wait()
    return qemu


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--www", metavar="DIR", help="run an HTTP server for this directory")
    parser.add_argument("--port", type=int, default=8000, help="the HTTP server's (%(default)s)")
    parser.add_argument("--forward", action="append", default=[], metavar="PORT:PORT",
                        help="a TCP port here, and the board's that it leads to (repeatable)")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if not args.command:
        parser.error("there is no command")
    if args.www:
        www = http.server.ThreadingHTTPServer(("127.0.0.1", args.port),
                                              functools.partial(Files, directory=args.www))
        threading.Thread(target=www.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="simnet") as directory:
        net = f"{directory}/net"
        qemu = start(net, args.forward)
        try:
            status = subprocess.run([a.replace("{net}", net) for a in args.command]).returncode
        finally:
            if qemu.poll() is not None:
                sys.exit(f"simnet.py: QEMU ended with status {qemu.returncode}")
            qemu.terminate()
            qemu.wait()
    sys.exit(status)


if __name__ == "__main__":
    main()
