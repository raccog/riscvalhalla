#!/usr/bin/env python3
"""Tests the SSH server of the microkernel in the simulation of the whole design, with OpenSSH.

    tests/soc/ssh_test.py target/soc/sim2/Vsoc target/kernel-ssh.img target/ssh-test/id_ed25519

The kernel boots from an SD card, and lets in the key given here. QEMU has the network, as for
tools/simnet.py. Each case is a simulation of its own. Seconds of the board are some 40 times shorter
than on the FPGA, by the kernel's TIME_HZ, so that the 30 that a visitor has pass in minutes.
"""
import argparse
import concurrent.futures
import os
import random
import re
import select
import socket
import subprocess
import sys
import tempfile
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

    def wait_for(self, text, seconds=100):
        """Returns what came since the last time, up to the end of this."""
        end = time.monotonic() + seconds
        while text not in self.said[self.seen:]:
            if not self.receive(end):
                raise Error(f"ssh ended before {text!r}: {self.said[-600:]!r}")
        start, self.seen = self.seen, self.said.index(text, self.seen) + len(text)
        return self.said[start:self.seen]

    def end(self, seconds=100):
        """Its status, and all that it said."""
        end = time.monotonic() + seconds
        while self.receive(end):
            pass
        return self.process.wait(), self.said.decode(errors="replace")

    def ask(self, line, seconds=100):
        self.process.stdin.write(line + b"\r")
        said = self.wait_for(b"\n> ", seconds).replace(b"\r", b"")
        # What `ssh -v` says of itself can come between any two packets, so in the middle of a line.
        return re.sub(rb"debug1: [^\n]*\n", b"", said).decode()


class Case:
    """A board that is on, and what has to be stopped after it."""

    def __init__(self, args, directory, options):
        self.key, self.directory, self.clients = args.key, directory, []
        self.port, self.plain_port = free_ports(2)
        net = f"{directory}/net"
        self.qemu = simnet.start(net, [f"{self.port}:22", f"{self.plain_port}:23"])
        # The simulation could write to the card, but this kernel does not.
        self.line = SimLine([args.sim, "--sd", args.card, "--net", net, *options])
        self.board = Board(self.line, 60)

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
        for bad in (b"no random numbers", b"was stopped", b"exited"):
            if bad in said:
                raise Error(f"the board said {said!r}")
        said = wait_for(self.board, b"\r\n", 60).decode()
        return re.fullmatch(r"(SHA256:\S{43}), (.*)\r\n", said).groups()

    def log_in(self, *options, seconds=100):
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
    """Everything but the right key, and commands and files even for that."""
    key, _ = case.host_key()
    wrong = case.make_key("ed25519")
    for options in ({"key": wrong}, {"key": case.make_key("rsa")},
                    {"key": wrong, "password": True}):
        password = options.pop("password", False)
        extra = ["-o", "PreferredAuthentications=password"] if password else []
        status, said = Client(case, *extra, **options).end()
        if status != 255 or DENIED not in said or "Authenticated" in said:
            raise Error(f"{options}, {password}: status {status}, {said!r}")
    client = Client(case, "-T", "-o", "RequestTTY=no", command=["caps"])
    status, said = client.end(200)
    if status == 0 or "table" in said or "Authenticated" not in said:
        raise Error(f"a command: status {status}, {said!r}")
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
    with open(os.path.join(HERE, "../support/shell-password.txt"), "rb") as file:
        password = file.read().strip()
    line = case.board.line
    # The simulated line is so fast that the board loses what comes in one piece.
    for at in range(0, len(password) + 1, 4):
        line.write((password + b"\r")[at:at + 4])
        time.sleep(0.6)
    wait_for(case.board, b"help has the commands\r\n> ", 300)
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
    parser.add_argument("--only", nargs="+", metavar="CASE", help="such as is_silent")
    args = parser.parse_args()
    # A key that others can read is refused by `ssh`.
    os.chmod(args.key, 0o600)

    with tempfile.TemporaryDirectory(prefix="ssh") as shared:
        secret = f"{shared}/secret"
        with open(secret, "wb") as file:
            file.write(os.urandom(32))
        has_secret = ["--secret", secret]
        cases = [(works, []), (refuses, []), (runs, []), (much, []), (is_silent, has_secret),
                 (breaks_off, has_secret), (does_not_start, STUCK)]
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

        with concurrent.futures.ThreadPoolExecutor(min(6, os.cpu_count() or 1)) as pool:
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
