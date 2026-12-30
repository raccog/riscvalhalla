#!/usr/bin/env python3
"""Tests the SSH server of the microkernel in the simulation of the whole design, with OpenSSH.

    tests/soc/ssh_test.py target/soc/sim2/Vsoc target/kernel-ssh.img target/ssh-test/id_ed25519

The kernel boots from an SD card, and lets in the key given here. QEMU has the network, as for
tools/simnet.py. Each case is a simulation of its own. Seconds of the board are some 40 times shorter
than on the FPGA, by the kernel's TIME_HZ, so that the 30 that a visitor has pass in minutes.
"""
import argparse
import concurrent.futures
import datetime
import functools
import http.server
import os
import pathlib
import random
import re
import select
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "../../tools"))
import simnet  # noqa: E402
from netboot_test import Board, Error, SimLine, wait_for  # noqa: E402

DENIED = "Permission denied (publickey)."


def free_ports(count):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(count)]
    ports = [one.getsockname()[1] for one in held]
    for one in held:
        one.close()
    return ports


class Client:
    """An `ssh` at work, that shows how it gets on."""

    def __init__(self, case, *options, key=None, command=()):
        self.process = subprocess.Popen(
            ["ssh", "-v", "-F", "none", "-p", str(case.port), "-i", key or case.key, "-tt",
             "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-o", "ConnectTimeout=3000",
             "-o", f"UserKnownHostsFile={case.directory}/known", "-o", "GlobalKnownHostsFile=none",
             "-o", "StrictHostKeyChecking=accept-new", "-o", "NumberOfPasswordPrompts=0",
             *options, "anyone@127.0.0.1", *command],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, bufsize=0)
        case.clients.append(self.process)
        self.said = b""
        self.seen = 0

    def receive(self, end):
        """Returns False if there is no more."""
        if not select.select([self.process.stdout], [], [], max(0, end - time.monotonic()))[0]:
            raise Error(f"ssh waits, after {self.said[-600:]!r}")
        data = self.process.stdout.read(65536)
        self.said += data
        return bool(data)

    def wait_for(self, text, seconds=300):
        """Returns what came since the last time, up to the end of this."""
        end = time.monotonic() + seconds
        while text not in self.said[self.seen:]:
            if not self.receive(end):
                raise Error(f"ssh ended before {text!r}: {self.said[-600:]!r}")
        start, self.seen = self.seen, self.said.index(text, self.seen) + len(text)
        return self.said[start:self.seen]

    def end(self, seconds=300):
        """Its status, and all that it said."""
        end = time.monotonic() + seconds
        while self.receive(end):
            pass
        return self.process.wait(), self.said.decode(errors="replace")

    def ask(self, line, seconds=300):
        self.process.stdin.write(line + b"\r")
        said = self.wait_for(b"\n> ", seconds).replace(b"\r", b"")
        # What `ssh -v` says of itself can come between any two packets, so in the middle of a line.
        return re.sub(rb"debug1: [^\n]*\n", b"", said).decode()


class Case:
    """A board that is on, and what has to be stopped after it."""

    def __init__(self, args, directory, options):
        self.key, self.directory, self.clients = args.key, directory, []
        self.args = args
        net = f"{directory}/net"
        self.start_network(net)
        self.ssh = ["ssh", "-q", "-T", "-F", "none", "-p", str(self.port), "-i", self.key,
                    "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-o", "ConnectTimeout=3000",
                    "-o", "UserKnownHostsFile=/dev/null", "-o", "StrictHostKeyChecking=no",
                    "anyone@127.0.0.1"]
        self.fast = bool(args.elf)
        if self.fast:
            self.start_board = lambda card: SimLine([
                args.sim, "--harts", "2", "--dram-mb", "128", "--zimt",
                "--card", card, "--net", net, *options, args.elf,
            ])
        else:
            self.start_board = lambda card: SimLine([args.sim, "--sd", card, "--net", net, *options])
        # All cases have this one, but there is no volume on it, so the kernel does not write to it.
        self.line = self.start_board(args.card)
        self.board = Board(self.line, 60)

    def restart(self, card):
        """Turns the power off, and on again with this card in the slot."""
        self.line.process.kill()
        self.line.close()
        # Its socket stays when it is killed.
        pathlib.Path(f"{self.directory}/net.board").unlink(missing_ok=True)
        self.line = self.start_board(card)
        self.board = Board(self.line, 60)

    def start_network(self, net):
        """Something else can take a port before QEMU does, which then ends at once."""
        for _ in range(5):
            self.port, self.plain_port, self.web_port = free_ports(3)
            self.qemu = simnet.start(
                net, [f"{self.port}:22", f"{self.plain_port}:23", f"{self.web_port}:80"],
                f"{self.directory}/frames")
            if self.qemu.poll() is None:
                return
        raise Error(f"QEMU ended with status {self.qemu.returncode}, five times")

    def stop(self):
        for process in [self.qemu, self.line.process, *self.clients]:
            process.kill()
            process.wait()
        self.line.close()

    def make_key(self, kind):
        name = f"{self.directory}/{kind}"
        if not os.path.exists(name):
            subprocess.run(["ssh-keygen", "-q", "-t", kind, "-N", "", "-f", name], check=True)
        return name

    def connect(self, port=None):
        return socket.create_connection(("127.0.0.1", port or self.port), 10)

    def host_key(self):
        """From the serial line: the fingerprint, and where it is from."""
        said = wait_for(self.board, b"the SSH host key is ", 400)
        # The file server, as there is no volume.
        said = said.replace(b"program files exited with 0", b"")
        for bad in (b"no random numbers", b"was stopped", b"exited"):
            if bad in said:
                raise Error(f"the board said {said!r}")
        said = wait_for(self.board, b"\r\n", 60).decode()
        return re.fullmatch(r"(SHA256:\S{43}), (.*)\r\n", said).groups()

    def type_on_line(self, text):
        """The simulated line is so fast that the board loses what comes in one piece."""
        for at in range(0, len(text), 4):
            self.board.line.write(text[at:at + 4])
            time.sleep(0.02 if self.fast else 0.6)

    def log_in_on_line(self):
        with open(os.path.join(HERE, "../support/shell-password.txt"), "rb") as file:
            self.type_on_line(file.read().strip() + b"\r")
        wait_for(self.board, b"help has the commands\r\n> ", 300)

    def log_in(self, *options, seconds=300):
        client = Client(self, *options)
        client.wait_for(b'using "publickey"', seconds)
        client.wait_for(b"\n> ")
        return client


def expect(what, got, want):
    if got != want:
        raise Error(f"{what}: {got!r}, not {want!r}")


def leave(client):
    client.process.stdin.write(b"exit\r")
    status, said = client.end()
    if status != 0:
        raise Error(f"after exit: status {status}, {said[-600:]!r}")


def works(case, rng):
    """The commands, and `exit`. The host key is that on the serial line."""
    key, origin = case.host_key()
    expect("the origin", origin, "a new one at each start, as the board has no secret")
    client = case.log_in()
    said = client.said.decode(errors="replace")
    for part in (f"Server host key: ssh-ed25519 {key}", "kex: algorithm: mlkem768x25519-sha256"):
        if part not in said:
            raise Error(f"no {part!r} in {said!r}")
    if "post-quantum" in said:
        raise Error(f"ssh warns: {said!r}")
    for command, want in ((b"help", "ends the session"), (b"echo a b", "\na b\n"),
                          (b"uptime", "\n"), (b"net", "10.0.2.15"), (b"caps", "table"),
                          (b"nonsense", "help")):
        said = client.ask(command)
        if want not in said:
            raise Error(f"{command!r}: {said!r}")
    # Whoever comes now has to wait.
    with case.connect() as other:
        other.settimeout(2)
        try:
            raise Error(f"a second visitor got {other.recv(100)!r}")
        except TimeoutError:
            pass
        leave(client)
        other.settimeout(100)
        if not other.recv(100).startswith(b"SSH-2.0-"):
            raise Error("the next visitor gets no answer")
    # Where there is SSH, nobody is to send a password as it is.
    with case.connect(case.plain_port) as plain:
        plain.settimeout(30)
        try:
            expect("port 23", plain.recv(100), b"")
        except ConnectionResetError:
            pass
    leave(case.log_in())
    return key


def refuses(case, rng):
    """Everything but the right key, and `sftp` and long commands even for that."""
    key, _ = case.host_key()
    wrong = case.make_key("ed25519")
    for options in ({"key": wrong}, {"key": case.make_key("rsa")},
                    {"key": wrong, "password": True}):
        password = options.pop("password", False)
        extra = ["-o", "PreferredAuthentications=password"] if password else []
        status, said = Client(case, *extra, **options).end()
        if status != 255 or DENIED not in said or "Authenticated" in said:
            raise Error(f"{options}, {password}: status {status}, {said!r}")
    for options, command in ((["-s"], "sftp"), ([], "echo " + 252 * "a")):
        status, said = Client(case, *options, command=[command]).end(200)
        if status != 255 or "Authenticated" not in said:
            raise Error(f"{command}: status {status}, {said!r}")
    leave(case.log_in(seconds=200))
    return key


def runs(case, rng):
    """Programs, which Ctrl-C and the end of the connection stop, beside the shell on the serial line."""
    key, _ = case.host_key()
    client = case.log_in()
    expect("hello", client.ask(b"run hello a b"), " run hello a b\nhello a b\n> "[1:])
    primes = [n for n in range(2, 300) if all(n % d for d in range(2, int(n ** 0.5) + 1))]
    expect("primes", client.ask(b"run primes 300"),
           "run primes 300\n" + "".join(f"{prime}\n" for prime in primes) + "> ")
    said = client.ask(b"run trial check")
    if "all is as it should be" not in said:
        raise Error(f"check: {said!r}")
    said = client.ask(b"run trial crash")
    if "it crashed" not in said:
        raise Error(f"crash: {said!r}")
    for what, sign in ((b"trial compute", b"compute\r\n"), (b"trial read", b"read\r\n"),
                       (b"trial print", b"on and on\r\non and on\r\n"), (b"primes", b"\n97\r\n")):
        client.process.stdin.write(b"run " + what + b"\r")
        client.wait_for(sign)
        if what == b"trial read":
            client.process.stdin.write(b"abc")
            client.wait_for(b"got ")
        if what == b"trial print":
            client.wait_for(sign * 15)
        client.process.stdin.write(b"\x03")
        said = client.wait_for(b"^C\r\n> ")
        # Lines share packets here, which end anywhere in one. If one were lost, this would show it.
        if what == b"trial print" and not re.fullmatch(rb"(on and on\r\n)*(on and on|\r)?\^C\r\n> ", said):
            raise Error(f"it printed {said!r}")
        expect(f"after {what}", client.ask(b"echo a"), "echo a\na\n> ")

    # Both shells at once.
    case.log_in_on_line()
    line = case.board.line
    line.write(b"run primes\r")
    wait_for(case.board, b"\n11\r\n", 100)
    client.process.stdin.write(b"run primes\r")
    client.wait_for(b"\n11\r\n")
    line.write(b"\x03")
    wait_for(case.board, b"^C\r\n> ", 100)
    # The other goes on, and ends with the connection.
    client.wait_for(b"\r\n", 100)
    client.wait_for(b"\r\n", 100)
    client.process.kill()
    client = case.log_in(seconds=300)
    expect("the next visitor", client.ask(b"run hello"), "run hello\nhello\n> ")
    # So does one that waits for a key.
    client.process.stdin.write(b"run trial read\r")
    client.wait_for(b"read\r\n")
    client.process.kill()
    client = case.log_in(seconds=300)
    expect("the last visitor", client.ask(b"run hello"), "run hello\nhello\n> ")
    leave(client)
    line.write(b"run hello\r")
    wait_for(case.board, b"\r\nhello\r\n> ", 100)
    return key


class Files:
    """Programs for `put`: `sendable` with other bytes in it, and what it prints of them."""

    def __init__(self, args, rng):
        with open(args.program, "rb") as file:
            self.file = file.read()
        with open(os.path.join(HERE, "../../kernel/programs/src/sendable.bytes"), "rb") as file:
            self.replaced = file.read()
        expect("the bytes to replace", self.file.count(self.replaced), 1)
        self.rng = rng

    def new(self):
        """A file, and its number. It has every value that a byte can have, so Ctrl-C too."""
        new = bytes(range(256)) + self.rng.randbytes(len(self.replaced) - 256)
        total = 0xcbf29ce484222325
        for byte in new:
            total = (total ^ byte) * 0x100000001b3 % 2**64
        return self.file.replace(self.replaced, new), f"{total:016x}\n"


def tiny(result):
    """The smallest program: it ends with this."""
    # li a7, ENDPOINT_CALL; li a0, slot::ENDPOINT; li a1, console::END; li a2, result; li a6, 0;
    # ecall; j .
    values = ((17, 0x60), (10, 5), (11, 32), (12, result), (16, 0))
    code = struct.pack("<7I", *(value << 20 | to << 7 | 0x13 for to, value in values), 0x73, 0x6f)
    start = 1 << 32
    header = b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + struct.pack(
        "<HHIQQQIHHHHHH", 2, 243, 1, start, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    part = struct.pack("<IIQQQQQQ", 1, 5, 120, start, start, len(code), len(code), 4096)
    return header + part + code


def command(case, line, data=b"", seconds=1000):
    """As `ssh board LINE < FILE`. Returns the status and what came."""
    began = time.monotonic()
    done = subprocess.run([*case.ssh, line], input=data, timeout=seconds, capture_output=True)
    print(f"    {line[:20]!r} with {len(data)} bytes took {time.monotonic() - began:.0f} s", flush=True)
    if done.stderr:
        raise Error(f"{line}: ssh says {done.stderr!r}")
    return done.returncode, done.stdout.decode().replace("\r\n", "\n")


def commands(case, rng):
    """Without a prompt. The end of what is typed is not the end of the visit."""
    key, _ = case.host_key()
    said = command(case, "uptime")
    if said[0] != 0 or not re.fullmatch(r"\d+:\d\d:\d\d, in hours, minutes and seconds\n", said[1]):
        raise Error(f"uptime: {said}")
    said = command(case, "version")
    if not re.fullmatch(r"kernel \d+\.\d+\.\d+\n([a-z-]+ \d+\.\d+\.\d+\n){8}ssh-server \d+\.\d+\.\d+\n", said[1]):
        raise Error(f"version: {said}")
    expect("nonsense", command(case, "nonsense"), (1, "there is no such command; try help\n"))
    expect("no input", command(case, "run primes 12"), (0, "2\n3\n5\n7\n11\n"))
    expect("a result", command(case, "run trial end xyz"), (4, "it ended with 4\n"))
    expect("some input", command(case, "run trial read", b"abcq"), (0, "got abcq\n"))
    long = "echo " + 251 * "a"
    expect("a long one", command(case, long), (0, long[5:] + "\n"))
    # Lines for the prompt, and no more after them. The program is not stopped by that.
    done = subprocess.run(case.ssh, input=b"run primes 5\n", timeout=300, capture_output=True)
    expect("lines", (done.returncode, done.stdout.replace(b"\r", b"")[-20:]), (0, b"run primes 5\n2\n3\n5\n> "[-20:]))
    # Whoever is stopped, by the test or by Ctrl-C, stops the program.
    client = Client(case, command=["run trial compute"])
    client.wait_for(b"compute\r\n", 200)
    client.process.kill()
    client = Client(case, command=["run trial compute"])
    client.wait_for(b"compute\r\n", 200)
    client.process.stdin.write(b"\x03")
    client.wait_for(b"^C\r\n")
    expect("after Ctrl-C", client.end()[0], 1)
    return key


def sends(case, rng):
    """Programs that `run` starts and the kernel did not come with."""
    key, _ = case.host_key()
    files = Files(case.args, rng)
    for _ in range(2):
        file, total = files.new()
        expect("put", command(case, "put new", file), (0, f"{len(file)} bytes, for run\n"))
        expect("run", command(case, "run new", b"a\nbc"), (4, f"{total}a\nbcit ended with 4\n"))
    return key


def keeps_the_old(case, rng):
    """What is not a whole program does not take the place of one."""
    key, _ = case.host_key()
    files = Files(case.args, rng)
    file, total = files.new()
    expect("put", command(case, "put new", file)[0], 0)
    # Of another program, as the same bytes in the place of the old ones would do no harm.
    with open(os.path.join(os.path.dirname(case.args.program), "trial"), "rb") as other:
        other = other.read()
    for what, data, why in (("cut short", other[:300], "Damaged"), ("nothing", b"", "NoProgram"),
                            ("no program", b"#!/bin/sh\n", "NoProgram")):
        want = (1, f"{len(data)} bytes came, which cannot be started: {why}\n")
        expect(what, command(case, "put new", data), want)
    expect("the last whole one", command(case, "run new"), (0, total))
    listed = f"the programs are: hello 0.1.0, primes 0.1.0, trial 0.5.0, new 0.1.0 ({len(file)} bytes, sent)\n"
    expect("the list", command(case, "run"), (0, listed))
    # The connection breaks when some of it has come.
    client = subprocess.Popen([*case.ssh, "put new"], stdin=subprocess.PIPE)
    case.clients.append(client)
    client.stdin.write(other[:len(other) // 2])
    client.stdin.flush()
    time.sleep(2 if case.fast else 100)
    expect("half of a file", client.poll(), None)
    client.kill()
    expect("still the last whole one", command(case, "run new"), (0, total))
    return key


def fills_up(case, rng):
    """There is room for seven programs."""
    key, _ = case.host_key()
    for name in range(1, 8):
        expect("put", command(case, f"put p-{name}", tiny(name)), (0, "148 bytes, for run\n"))
    # These are refused before all has come.
    more = tiny(8) + bytes(5000)
    expect("an eighth", command(case, "put p-8", more),
           (1, "there are 7 programs already; drop removes one\n"))
    expect("one of them anew", command(case, "put p-4", tiny(44))[0], 0)
    client = case.log_in()
    said = client.ask(b"run")
    expect("the list", sorted(re.findall(r"p-\d \(148 bytes, sent\)", said)),
           [f"p-{name} (148 bytes, sent)" for name in range(1, 8)])
    for name in range(1, 8):
        result = 44 if name == 4 else name
        expect(name, client.ask(f"run p-{name}".encode()), f"run p-{name}\nit ended with {result}\n> ")
    expect("drop", client.ask(b"drop p-4"), "drop p-4\n> ")
    expect("what is no more", client.ask(b"run p-4").split("\n")[1], "there is no such program")
    leave(client)
    expect("in its place", command(case, "put p.8_", tiny(8))[0], 0)
    expect("a bad name", command(case, "put a/b", more),
           (1, "a name has 1 to 16 letters, digits, or - _ .\n"))
    expect("a name of the kernel's", command(case, "put hello", more),
           (1, "the kernel has a program with that name\n"))
    expect("the new one", command(case, "run p.8_"), (8, "it ended with 8\n"))
    return key


def make_card(case, files=()):
    """With the kernel, and a volume with these files, each a path and its bytes. A path that ends with a
    slash is a directory."""
    args = case.args
    volume, card, content = (f"{case.directory}/{name}" for name in ("volume", "card", "content"))

    def tool(*arguments):
        subprocess.run([args.fs_image, *arguments], check=True, stdout=subprocess.DEVNULL)

    tool("create", volume, "16")
    for path, data in files:
        if path.endswith("/"):
            tool("mkdir", volume, path.rstrip("/"))
            continue
        with open(content, "wb") as file:
            file.write(data)
        tool("put", volume, content, path)
    kernel = os.path.splitext(args.card)[0] + ".bin"
    subprocess.run([sys.executable, os.path.join(HERE, "../../tools/sdimage.py"), "--volume", volume, card,
                    f"{kernel}@0x80000000"], check=True, stdout=subprocess.DEVNULL)
    return volume, card


def curl(case, path, *options):
    """Returns the status and what came."""
    end = time.monotonic() + 3000
    while True:
        done = subprocess.run(["curl", "-sS", "--path-as-is", "--max-time", "3000", "-w", "%{stderr}%{http_code}",
                               *options, f"http://127.0.0.1:{case.web_port}{path}"], capture_output=True)
        # QEMU gives up if the board does not take a connection within 75 s, which are few for the
        # simulated board, and then drops some new ones too. `resets` tells if it was the board.
        gave_up = done.returncode in (7, 55, 56) and done.stderr.endswith(b"\n000")
        if not gave_up or time.monotonic() > end:
            break
        time.sleep(1)
    if done.returncode:
        raise Error(f"{path}: curl ended with {done.returncode}: {done.stderr!r}")
    return int(done.stderr), done.stdout


def resets(case, port):
    """How many connections to this port the board has reset."""
    with open(f"{case.directory}/frames", "rb") as file:
        data = file.read()
    count, at = 0, 24
    while at + 16 <= len(data):
        size = struct.unpack_from("<I", data, at + 8)[0]
        frame, at = data[at + 16:at + 16 + size], at + 16 + size
        if frame[12:14] != b"\x08\0" or len(frame) < 54 or frame[23] != 6:
            continue
        tcp = frame[14 + 4 * (frame[14] & 15):]
        count += int.from_bytes(tcp[:2]) == port and bool(tcp[13] & 4)
    return count


def serves(case, rng):
    """Files to visitors, by `run --port 80 web`, and SSH whatever these do."""
    key, _ = case.host_key()
    with open(os.path.join(os.path.dirname(case.args.program), "web"), "rb") as file:
        web = file.read()
    put = (0, f"{len(web)} bytes, for run\n")
    expect("put", command(case, "put web", web), put)
    expect("without a port", command(case, "run web"),
           (1, "it has no network; start it with run --port 80 web\nit ended with 1\n"))
    expect("without a card", command(case, "run --port 80 web"),
           (1, "there is no storage, so there is nothing to show\nit ended with 1\n"))

    page = b'<link rel="stylesheet" href="style.css"><img src="a/picture.png"><img src="a/other.jpg">'
    files = {"index.html": page, "style.css": b"body { color: red }\n" * 50,
             "a/picture.png": rng.randbytes(20_000), "a/other.jpg": rng.randbytes(5_841)}
    large = rng.randbytes(200_000)
    paths = [(name, None) for name in ("/data/", "/data/web/", "/data/web/a/")]
    paths += [(f"/data/web/{name}", data) for name, data in files.items()]
    _, card = make_card(case, [*paths, ("/data/web/large", large)])
    case.restart(card)
    case.host_key()
    expect("put", command(case, "put web", web), put)
    case.log_in_on_line()
    case.type_on_line(b"run --port 22 web\r")
    wait_for(case.board, b"that port is in use\r\n> ", 100)

    def start():
        case.type_on_line(b"run --port 80 web\r")
        wait_for(case.board, b"the web server is ready\r\n", 200)
    start()

    def get(name):
        status, data = curl(case, "/" + ("" if name == "index.html" else name))
        expect(f"the status of {name}", status, 200)
        if data != files[name]:
            raise Error(f"{name}: {len(data)} bytes, which are wrong")
    for name in files:
        get(name)
    began = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(20) as pool:
        list(pool.map(get, list(files) * 5))
    print(f"    20 visitors at once took {time.monotonic() - began:.0f} s", flush=True)
    for path, options, status in (("/none", [], 404), ("/a", [], 404), ("/../../programs/web", [], 400),
                                  ("/%2e%2e/%2e%2e/programs/web", [], 400), ("/", ["-d", "a=b"], 405),
                                  ("/", ["-H", "X: " + 3000 * "x"], 431)):
        got, data = curl(case, path, *options)
        expect(path, (got, data.split()[0]), (status, str(status).encode()))
    status, head = curl(case, "/a/picture.png", "-I")
    if status != 200 or b"Content-Length: 20000\r\n" not in head or b"Content-Type: image/png\r\n" not in head:
        raise Error(f"HEAD: {head!r}")
    said = command(case, "net")[1]
    if "open ports 22 80\n" not in said:
        raise Error(f"net: {said!r}")

    expect("connections that the board has reset", resets(case, 80), 0)

    # Visitors who say nothing. There are always some more, and SSH works all the same.
    stop = threading.Event()

    def be_silent():
        while not stop.is_set():
            with case.connect(case.web_port) as silent:
                silent.settimeout(1)
                while not stop.is_set():
                    try:
                        if not silent.recv(100):
                            break
                    except TimeoutError:
                        pass
                    except ConnectionResetError:
                        break
    silent = [threading.Thread(target=be_silent, daemon=True) for _ in range(6)]
    for one in silent:
        one.start()
    try:
        time.sleep(2 if case.fast else 20)
        expect("SSH beside silent visitors", command(case, "echo a"), (0, "a\n"))
    finally:
        stop.set()
    for one in silent:
        one.join()
    # These stay for as long as they may, once the others have left.
    time.sleep(3 if case.fast else 100)
    silent = [case.connect(case.web_port) for _ in range(4)]
    time.sleep(0.2 if case.fast else 10)
    began = time.monotonic()
    get("index.html")
    took = time.monotonic() - began
    print(f"    a page after four silent visitors took {took:.1f} s", flush=True)
    # That is 10 s on the board (~1 s at 12 MHz in the Rust simulator, >60 s on Vsoc).
    if took < (0.5 if case.fast else 60):
        raise Error("the four silent visitors were not in the way")
    for one in silent:
        one.close()

    # A file cannot be replaced while somebody gets it.
    def download():
        client = subprocess.Popen(["curl", "-sS", f"http://127.0.0.1:{case.web_port}/large", "-N", "-o",
                                   f"{case.directory}/large"], stderr=subprocess.PIPE)
        case.clients.append(client)
        return client
    print("    " + command(case, "uptime")[1].strip(), flush=True)
    client = download()
    wait_for(case.board, b"/large 200 200000\r\n", 300)
    began = time.monotonic()
    expect("a file in use", command(case, "put /data/web/large", b"new"), (1, "that is in use\n"))
    expect("the download", (client.wait(3000), client.stderr.read()), (0, b""))
    print(f"    200 KB took {time.monotonic() - began:.0f} s", flush=True)
    print("    " + command(case, "uptime")[1].strip(), flush=True)
    with open(f"{case.directory}/large", "rb") as file:
        expect("what was downloaded", file.read() == large, True)
    expect("put a page", command(case, "put /data/web/index.html", b"new"), (0, "3 bytes\n"))
    files["index.html"] = b"new"
    get("index.html")

    # The visitor sees that something is missing, and the port is free at once.
    part = pathlib.Path(f"{case.directory}/large")
    part.unlink()
    client = download()
    wait_for(case.board, b"/large 200 200000\r\n", 300)
    for _ in range(600):
        if part.exists() and part.stat().st_size:
            break
        time.sleep(0.05 if case.fast else 0.5)
    case.board.line.write(b"\x03")
    wait_for(case.board, b"^C\r\n> ", 100)
    # Reset by the peer, or fewer bytes than there should be.
    if client.wait(300) not in (18, 56):
        raise Error(f"after Ctrl-C curl ended with {client.returncode}")
    if resets(case, 80) == 0:
        raise Error("after Ctrl-C there was no reset")
    start()
    get("style.css")
    case.board.line.write(b"\x03")
    wait_for(case.board, b"^C\r\n> ", 100)

    # So it is if the connection that started the program is lost.
    client = Client(case, command=["run --port 80 web"])
    client.wait_for(b"the web server is ready\r\n", 300)
    get("style.css")
    client.process.kill()
    for _ in range(60):
        if "open ports 22\n" in (said := command(case, "net")[1]):
            break
    else:
        raise Error(f"after the connection was lost: {said!r}")
    start()
    get("style.css")
    return key


def stores(case, rng):
    """What was sent is still there after a restart."""
    args = case.args
    volume, card = make_card(case)
    case.restart(card)
    case.host_key()
    files = Files(args, rng)
    file, total = files.new()
    said = f"{len(file)} bytes, for run\n"
    expect("put", command(case, "put new", file), (0, said))
    expect("run", command(case, "run new", b"a\nbc"), (4, f"{total}a\nbcit ended with 4\n"))
    text = bytes(range(256)) * 12 + b"the end"
    expect("put a file", command(case, "put /notes", text), (0, f"{len(text)} bytes\n"))
    expect("a directory that is not there", command(case, "put /x/y", text),
           (1, "there is no such file or directory\n"))
    expect("its own files", command(case, "run trial files"), (0, "its files are as they should be\n"))

    case.restart(card)
    case.host_key()
    expect("run after a restart", command(case, "run new"), (0, total))
    done = subprocess.run([*case.ssh, "cat /notes"], timeout=1000, capture_output=True)
    expect("cat after a restart", (done.returncode, done.stdout), (0, text))
    status, said = command(case, "ls")
    names = {line.split()[-1] for line in said.splitlines()}
    expect("ls", (status, names), (0, {"programs/", "notes", "data/"}))
    expect("ls", command(case, "ls data/trial"), (0, "     5000  file\n"))
    expect("drop", command(case, "drop new"), (0, ""))
    expect("what is no more", command(case, "run new")[0], 1)

    # As the host sees it.
    with open(card, "rb") as whole, open(volume, "wb") as part:
        whole.seek((2048 + (32 << 11)) * 512)
        part.write(whole.read())
    subprocess.run([args.fs_image, "check", volume], check=True, stdout=subprocess.DEVNULL)
    got = subprocess.run([args.fs_image, "cat", volume, "/notes"], check=True, stdout=subprocess.PIPE).stdout
    expect("the file for the host", got, text)


def start_with_std(case, files=(), extra=()):
    """With a card that has programs with Rust's standard library, and these files."""
    programs = [("/programs/", None)]
    for name in ("checks", "crates", "visits", *extra):
        with open(f"{case.args.std}/{name}", "rb") as file:
            programs.append((f"/programs/{name}", file.read()))
    volume, card = make_card(case, [*programs, *files])
    case.restart(card)
    case.host_key()
    return volume, card


WELL = (0, "all is as it should be\n")


def standard_checks(case, rng):
    """The threads and files of that library, on both cores."""
    start_with_std(case)
    for what in ("time", "threads", "files"):
        expect(what, command(case, f"run checks {what}", seconds=3600), WELL)


def standard_serves(case, rng):
    """Visitors to a program with that library, which has a thread for each of four."""
    files = {"index.html": b"<p>hello</p>", "a/large": rng.randbytes(50_000)}
    paths = [(name, None) for name in ("/data/", "/data/visits/", "/data/visits/a/")]
    start_with_std(case, paths + [(f"/data/visits/{name}", data) for name, data in files.items()])
    expect("without a port", command(case, "run visits denied", seconds=900),
           (0, "a program can only listen on the port of `run --port`\n" * 3))
    case.log_in_on_line()

    def start():
        case.type_on_line(b"run --port 80 visits\r")
        wait_for(case.board, b"ready at 0.0.0.0:80\r\n", 900)
    start()

    def get(name):
        expect(name, curl(case, f"/{name}"), (200, files[name]))
    began = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        list(pool.map(get, list(files) * 6))
    print(f"    12 pages for 8 visitors at once took {time.monotonic() - began:.0f} s", flush=True)
    for path, options, status in (("/none", [], 404), ("/../../programs/visits", [], 400), ("/", ["-d", "a=b"], 405)):
        expect(path, curl(case, path, *options)[0], status)
    # These four take all threads until their time to ask is over.
    silent = [case.connect(case.web_port) for _ in range(4)]
    time.sleep(0.2 if case.fast else 5)
    get("index.html")
    for one in silent:
        one.close()
    expect("SSH beside it", command(case, "echo a"), (0, "a\n"))
    case.board.line.write(b"\x03")
    wait_for(case.board, b"^C\r\n> ", 100)
    # Everything is free again.
    start()
    get("a/large")


def standard(case, rng):
    """One that is sent, random numbers, crates from elsewhere, and what is typed."""
    start_with_std(case)
    with open(f"{case.args.std}/notes", "rb") as file:
        notes = file.read()
    expect("put", command(case, "put notes", notes, seconds=1800), (0, f"{len(notes)} bytes, for run\n"))
    expect("notes", command(case, "run notes"), (0, "5050\n\n"))
    expect("random numbers", command(case, "run checks random"), WELL)
    status, said = command(case, "run crates", seconds=900)
    expect("crates", (status, said.splitlines()[-1]), (0, "2 threads, 399999"))
    expect("a line", command(case, "run checks read", b"a\r\nb"), (0, f'got "a"\n{WELL[1]}'))
    expect("an end", command(case, "run checks exit 7"), (7, "it ended with 7\n"))
    client = case.log_in()
    client.process.stdin.write(b"run checks busy\r")
    client.wait_for(b"all are busy", 900)
    client.process.stdin.write(b"\x03")
    client.wait_for(b"^C")
    client.wait_for(b"\n> ")
    client.process.stdin.write(b"run checks read\r")
    client.wait_for(b"\n")
    client.process.stdin.write(b"by hand\r")
    client.wait_for(b'got "by hand"', 900)


def dns_queries(case, host):
    """How many UDP DNS queries the board sent to QEMU's 10.0.2.3:53 for this hostname."""
    wire = b"".join(bytes([len(part)]) + part.encode("ascii") for part in host.split(".")) + b"\x00"
    board_ip, dns_ip = bytes([10, 0, 2, 15]), bytes([10, 0, 2, 3])
    with open(f"{case.directory}/frames", "rb") as file:
        data = file.read()
    count, at = 0, 24
    while at + 16 <= len(data):
        size = struct.unpack_from("<I", data, at + 8)[0]
        frame, at = data[at + 16:at + 16 + size], at + 16 + size
        if len(frame) < 42 or frame[12:14] != b"\x08\x00" or frame[23] != 17:
            continue
        if frame[26:30] != board_ip or frame[30:34] != dns_ip:
            continue
        udp = frame[14 + 4 * (frame[14] & 15):]
        if len(udp) >= 20 and int.from_bytes(udp[2:4], "big") == 53 and wire in udp[20:]:
            count += 1
    return count


def standard_client(case, rng):
    """Outbound TCP, UDP and DNS through QEMU's network, with `run --net fetch` and `ntp`."""
    volume, card = start_with_std(case, extra=("fetch", "ntp"))

    www_dir = pathlib.Path(case.directory) / "www"
    www_dir.mkdir()
    hello = b"hello from host http server\n"
    blob = rng.randbytes(32_000)
    (www_dir / "hello.txt").write_bytes(hello)
    (www_dir / "blob.bin").write_bytes(blob)

    class ClientHttp(simnet.Files):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            if self.path == "/redir":
                self.send_response(302)
                self.send_header("Location", "/hello.txt")
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()
                return
            if self.path == "/chunked":
                parts = (b"chunked ", b"over ", b"qemu slirp\n")
                self.send_response(200)
                self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Connection", "close")
                self.end_headers()
                for part in parts:
                    self.wfile.write(f"{len(part):x}\r\n".encode("ascii") + part + b"\r\n")
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
                return
            super().do_GET()

    httpd = http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), functools.partial(ClientHttp, directory=str(www_dir))
    )
    http_port = httpd.server_address[1]
    http_thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    http_thread.start()

    # Local SNTPv4 server on 127.0.0.1 (reachable from the board as 10.0.2.2:<ntp_port>).
    ntp_unix = 1_777_000_000
    ntp_frac = 0x8000_0000  # 500 ms
    ntp_stamp = struct.pack("!II", ntp_unix + 2_208_988_800, ntp_frac)
    ntp_utc = datetime.datetime.fromtimestamp(ntp_unix, datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
    ntp_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    ntp_sock.bind(("127.0.0.1", 0))
    ntp_sock.settimeout(0.2)
    ntp_port = ntp_sock.getsockname()[1]
    ntp_stop = threading.Event()

    def serve_ntp():
        while not ntp_stop.is_set():
            try:
                req, peer = ntp_sock.recvfrom(128)
            except TimeoutError:
                continue
            except OSError:
                break
            if len(req) >= 48 and (req[0] & 0x7) == 3:
                reply = bytearray(48)
                reply[0] = 0x24  # LI=0, VN=4, Mode=4 (server)
                reply[1] = 1     # stratum 1
                reply[24:32] = req[40:48]  # echo originate timestamp
                reply[32:40] = ntp_stamp
                reply[40:48] = ntp_stamp
                ntp_sock.sendto(reply, peer)

    ntp_thread = threading.Thread(target=serve_ntp, daemon=True)
    ntp_thread.start()

    try:
        # Capability gating: without --net, outbound TCP and UDP are denied.
        status, said = command(case, f"run fetch http://10.0.2.2:{http_port}/hello.txt", seconds=900)
        if status != 1 or "fetch: connect failed:" not in said:
            raise Error(f"fetch without --net: {(status, said)!r}")
        status, said = command(case, f"run ntp 10.0.2.2:{ntp_port}", seconds=900)
        if status != 1 or "ntp: cannot open UDP socket:" not in said:
            raise Error(f"ntp without --net: {(status, said)!r}")

        # Outbound HTTP/1.1: static text, redirect, chunked transfer, 404, and binary save to SD card.
        expect("fetch hello.txt",
               command(case, f"run --net fetch http://10.0.2.2:{http_port}/hello.txt", seconds=900),
               (0, hello.decode()))
        expect("fetch redirect",
               command(case, f"run --net fetch http://10.0.2.2:{http_port}/redir", seconds=900),
               (0, hello.decode()))
        expect("fetch chunked",
               command(case, f"run --net fetch http://10.0.2.2:{http_port}/chunked", seconds=900),
               (0, "chunked over qemu slirp\n"))
        status, said = command(case, f"run --net fetch http://10.0.2.2:{http_port}/missing", seconds=900)
        if status != 1 or "404" not in said:
            raise Error(f"fetch 404: {(status, said)!r}")
        expect("fetch save blob.bin",
               command(case, f"run --net fetch http://10.0.2.2:{http_port}/blob.bin blob.bin", seconds=900),
               (0, f"saved {len(blob)} bytes to blob.bin\n"))
        done = subprocess.run([*case.ssh, "cat /data/fetch/blob.bin"], timeout=1000, capture_output=True)
        expect("saved blob.bin bytes", (done.returncode, done.stdout == blob), (0, True))

        # Outbound UDP SNTPv4 through QEMU slirp NAT.
        status, said = command(case, f"run --net ntp 10.0.2.2:{ntp_port}", seconds=900)
        expected_prefix = f"{ntp_utc}.500 UTC (unix {ntp_unix}, stratum 1, rtt "
        expected_suffix = f" ms, from 10.0.2.2:{ntp_port})\n"
        if status != 0 or not (said.startswith(expected_prefix) and said.endswith(expected_suffix)):
            raise Error(f"ntp reply: {(status, said)!r}")

        # Real DHCP-learned DNS (10.0.2.3): querying an RFC 2606 .invalid name must send a real
        # DNS query to QEMU's 10.0.2.3:53 and fail cleanly whether online or offline.
        status, said = command(case, f"run --net fetch http://probe.invalid:{http_port}/", seconds=900)
        if status != 1 or "fetch: connect failed:" not in said:
            raise Error(f"fetch probe.invalid: {(status, said)!r}")
        if dns_queries(case, "probe.invalid") == 0:
            raise Error("no DNS query for probe.invalid sent to 10.0.2.3:53")

        # SSH and the network stack remain clean, with no leaked listening ports.
        expect("SSH after client", command(case, "echo ok"), (0, "ok\n"))
        said = command(case, "net")[1]
        if "address 10.0.2.15\n" not in said or "open ports 22\n" not in said:
            raise Error(f"net after client: {said!r}")
    finally:
        httpd.shutdown()
        httpd.server_close()
        http_thread.join(timeout=5)
        ntp_stop.set()
        ntp_sock.close()
        ntp_thread.join(timeout=5)

    # Confirm the saved file survived cleanly on the SD card image as seen from the host.
    with open(card, "rb") as whole, open(volume, "wb") as part:
        whole.seek((2048 + (32 << 11)) * 512)
        part.write(whole.read())
    subprocess.run([case.args.fs_image, "check", volume], check=True, stdout=subprocess.DEVNULL)
    got = subprocess.run([case.args.fs_image, "cat", volume, "/data/fetch/blob.bin"],
                         check=True, stdout=subprocess.PIPE).stdout
    expect("blob.bin on card volume", got == blob, True)


def much(case, rng):
    """With new keys for the encryption again and again, and the other algorithms."""
    key, _ = case.host_key()
    client = case.log_in("-o", "RekeyLimit=4K", "-o", "Ciphers=aes256-ctr",
                         "-o", "KexAlgorithms=curve25519-sha256")
    began = time.monotonic()
    for _ in range(12):
        text = rng.randbytes(30).hex()
        # A change of the keys takes seconds here, and one line can need two.
        said = client.ask(b"echo " + text.encode(), 300)
        if f"\n{text}\n" not in said:
            raise Error(f"echo {text}: {said!r}")
    count = client.said.count(b"SSH2_MSG_NEWKEYS received")
    print(f"    new keys {count} times in {time.monotonic() - began:.0f} s", flush=True)
    if count < 3:
        raise Error(f"new keys came {count} times")
    leave(client)
    return key


def is_silent(case, rng):
    """One who says nothing keeps the next waiting for 30 s, and no longer."""
    result = case.host_key()
    silent = case.connect()
    client = case.log_in(seconds=1500)
    silent.settimeout(5)
    data = b""
    while part := silent.recv(100):
        data += part
    if not data.startswith(b"SSH-2.0-"):
        raise Error(f"the silent one got {data!r}")
    leave(client)
    return result


def breaks_off(case, rng):
    """They send anything, or stop anywhere. tests.rs in kernel/ssh has more of what they send."""
    result = case.host_key()
    for i in range(40):
        with case.connect() as visitor:
            visitor.settimeout(20)
            sent = rng.randbytes(rng.randrange(3000))
            if i % 2:
                sent = b"SSH-2.0-x\r\n" + sent
            try:
                if i % 4 < 2:
                    visitor.recv(rng.randrange(1, 2000))
                visitor.sendall(sent[:rng.choice([0, 5, 100, 3000])])
                if i % 8 == 7:
                    visitor.recv(2000)
            except (ConnectionError, TimeoutError):
                pass
    # And in the middle of a login, and of a session.
    for text in (b"SSH2_MSG_KEXINIT received", b"SSH2_MSG_NEWKEYS received", b"\n> "):
        client = Client(case)
        client.wait_for(text, 200)
        client.process.kill()
    leave(case.log_in(seconds=200))
    return result


def does_not_start(case, rng):
    """Without random numbers there is no SSH, and the rest goes on."""
    wait_for(case.board, b"SSH does not start, as there are no random numbers\r\n", 400)
    with case.connect() as visitor:
        visitor.settimeout(20)
        try:
            expect("without random numbers", visitor.recv(100), b"")
        except (ConnectionResetError, TimeoutError):
            pass
    # An empty password, whose hash takes a while.
    case.board.line.write(b"\r")
    wait_for(case.board, b"password", 300)


STUCK = [arg for ring in range(5) for arg in ("--ring", f"{ring}=0")]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("sim")
    parser.add_argument("card", help="an image of an SD card with the kernel")
    parser.add_argument("key", help="the private key that it lets in")
    parser.add_argument("--program", metavar="ELF", help="`sendable`, to send it", default=os.path.join(
        HERE, "../../kernel/target/ssh/riscv64imac-unknown-none-elf/release/sendable"))
    parser.add_argument("--fs-image", help="the host's tool for volumes",
                        default=os.path.join(HERE, "../../target/fs-image"))
    parser.add_argument("--std", metavar="DIRECTORY", help="with the programs of `make std-tests`",
                        default=os.path.join(HERE, "../../target/std-tests/bin"))
    parser.add_argument("--elf", metavar="ELF",
                        help="boot this kernel ELF in the Rust simulator instead of Vsoc")
    parser.add_argument("--only", nargs="+", metavar="CASE", help="such as is_silent")
    args = parser.parse_args()
    # A key that others can read is refused by `ssh`.
    os.chmod(args.key, 0o600)

    with tempfile.TemporaryDirectory(prefix="ssh") as shared:
        secret = f"{shared}/secret"
        with open(secret, "wb") as file:
            file.write(os.urandom(32))
        has_secret = ["--secret", secret]
        cases = [(works, []), (refuses, []), (runs, []), (much, []), (sends, []),
                 (keeps_the_old, []), (commands, []), (stores, []), (serves, []),
                 (fills_up, []), (is_silent, has_secret),
                 (breaks_off, has_secret), (does_not_start, STUCK),
                 (standard, []), (standard_checks, []), (standard_serves, []),
                 (standard_client, [])]
        cases = [case for case in cases if case[0].__name__ in (args.only or [case[0].__name__])]

        def attempt(numbered):
            seed, (action, options) = numbered
            began = time.monotonic()
            # The names of sockets are to be short.
            with tempfile.TemporaryDirectory(prefix="ssh", dir="/tmp") as directory:
                case = Case(args, directory, ["--seed", str(seed), *options])
                try:
                    result = action(case, random.Random(seed))
                except (Error, OSError) as error:
                    print(f"FAIL {action.__name__}: {error!r}", flush=True)
                    return False, None
                finally:
                    case.stop()
            print(f"PASS {action.__name__} ({time.monotonic() - began:.0f} s)", flush=True)
            return True, result

        with concurrent.futures.ThreadPoolExecutor(min(13, os.cpu_count() or 1)) as pool:
            results = list(pool.map(attempt, enumerate(cases)))
    if not all(passed for passed, _ in results):
        sys.exit(1)
    # The same in two boots with one secret, although the random numbers were others, and new ones in
    # those without.
    with_secret = {result for _, result in results if isinstance(result, tuple)}
    without = [result for _, result in results if isinstance(result, str)]
    if len(with_secret) > 1 or len(set(without)) != len(without):
        sys.exit(f"FAIL the host keys: {with_secret} and {without}")
    if any(origin != "from the board's secret" for _, origin in with_secret):
        sys.exit(f"FAIL the origin: {with_secret}")
    print(f"{len(cases)} of {len(cases)} passed, and the host keys are as they should be")


if __name__ == "__main__":
    main()
