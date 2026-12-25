#!/usr/bin/env python3
"""Tests the debug module and the cores' debug mode by themselves, register by register,
over the simulated board's JTAG port. No OpenOCD or GDB: gdb_test.py uses those.

    tests/debug/dmi_test.py --harts 2 target/soc/sim2/Vsoc target/debug/target.elf
"""
import argparse
import os
import re
import socket
import struct
import subprocess
import sys
import traceback

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../tools"))
from board import Program  # noqa: E402

DATA0, DMCONTROL, DMSTATUS, HAWINDOW, ABSTRACTCS, COMMAND, ABSTRACTAUTO, PROGBUF, DMCS2 = (
    0x04, 0x10, 0x11, 0x15, 0x16, 0x17, 0x18, 0x20, 0x32)
IR_IDCODE, IR_DTMCS, IR_DMI = 0x09, 0x22, 0x23
TSELECT, TDATA1, TDATA2, DCSR, DPC = 0x7a0, 0x7a1, 0x7a2, 0x7b0, 0x7b1
MSTATUS, MISA, MIE, MTVEC, MEPC, MCAUSE, MIP, SATP, MCYCLE, MINSTRET, MHARTID = (
    0x300, 0x301, 0x304, 0x305, 0x341, 0x342, 0x344, 0x180, 0xb00, 0xb02, 0xf14)
EBREAK, S0, S1, A0, S2, S3 = 0x00100073, 8, 9, 10, 18, 19
BY_EBREAK, BY_TRIGGER, BY_REQUEST, BY_STEP, BY_RESET, BY_GROUP = range(1, 7)
BUSY, UNSUPPORTED, EXCEPTION, NOT_HALTED = 1, 2, 3, 4
EXECUTE, STORE, LOAD, ALL_MODES = 4, 2, 1, 0x58
M64 = (1 << 64) - 1


class Jtag:
    def __init__(self, port):
        self.socket = socket.create_connection(("127.0.0.1", port))
        self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.socket.settimeout(60)
        self.idle = 8
        self.ir = None
        self.clock("11111" "0")

    def clock(self, tms, tdi=0, read=False):
        """One TCK for each of `tms`. Returns TDO before each, if asked."""
        out = []
        for i, bit in enumerate(tms):
            pins = int(bit) << 1 | (tdi >> i & 1)
            out.append(f"{pins}{'R' if read else ''}{pins | 4}")
        self.socket.sendall("".join(out).encode() + b"0")
        if not read:
            return 0
        answer = b""
        while len(answer) < len(tms):
            answer += self.socket.recv(4096)
        return int(answer[::-1], 2)

    def scan(self, ir, value, bits, read=True):
        if ir != self.ir:
            self.clock("1100")
            self.clock("000001", ir)
            self.clock("10")
            self.ir = ir
        self.clock("100")
        result = self.clock("0" * (bits - 1) + "1", value, read)
        self.clock("10" + "0" * self.idle)
        return result


class Debugger:
    def __init__(self, jtag):
        self.jtag = jtag

    def dmi(self, addr, value, op):
        self.jtag.scan(IR_DMI, addr << 34 | value << 2 | op, 41, read=False)
        answer = self.jtag.scan(IR_DMI, 0, 41)
        assert answer & 3 == 0, f"dmi {addr:#x}: status {answer & 3}"
        return answer >> 2 & 0xffffffff

    def read(self, addr):
        return self.dmi(addr, 0, 1)

    def write(self, addr, value):
        self.dmi(addr, value, 2)

    def control(self, hart=0, haltreq=0, resumereq=0, ndmreset=0, ack=0, hasel=0, extra=0):
        self.write(DMCONTROL, haltreq << 31 | resumereq << 30 | ack << 28 | hasel << 26
                   | hart << 16 | extra | ndmreset << 1 | 1)

    def status(self):
        s = self.read(DMSTATUS)
        names = ["anyhalted", "allhalted", "anyrunning", "allrunning", "anyunavail", "allunavail",
                 "anynonexistent", "allnonexistent", "anyresumeack", "allresumeack",
                 "anyhavereset", "allhavereset"]
        return {name: s >> 8 + i & 1 for i, name in enumerate(names)} | {"version": s & 15}

    def wait(self, name, want=1, tries=200):
        for _ in range(tries):
            if self.status()[name] == want:
                return
        raise AssertionError(f"waited in vain for {name}: {self.status()}")

    def halt(self, hart=0):
        self.control(hart, haltreq=1)
        self.wait("allhalted")
        self.control(hart)

    def resume(self, hart=0):
        self.control(hart, resumereq=1)
        self.wait("allresumeack")

    def error(self):
        """Of the last command, which it waits for, and then clears."""
        for _ in range(100):
            s = self.read(ABSTRACTCS)
            if not s >> 12 & 1:
                break
        else:
            raise AssertionError("a command never ends")
        if s >> 8 & 7:
            self.write(ABSTRACTCS, 7 << 8)
        return s >> 8 & 7

    def command(self, value, want=0):
        self.write(COMMAND, value)
        got = self.error()
        assert got == want, f"command {value:#x}: error {got}, not {want}"

    def program(self, *words):
        for i, word in enumerate(words):
            self.write(PROGBUF + i, word)

    def data(self):
        return self.read(DATA0) | self.read(DATA0 + 1) << 32

    def set_data(self, value):
        self.write(DATA0, value & 0xffffffff)
        self.write(DATA0 + 1, value >> 32 & 0xffffffff)

    def reg(self, n, size=3):
        self.command(size << 20 | 1 << 17 | 0x1000 + n)
        return self.data()

    def set_reg(self, n, value, size=3):
        self.set_data(value)
        self.command(size << 20 | 1 << 17 | 1 << 16 | 0x1000 + n)

    def csr(self, n, want=0):
        saved = self.reg(S0)
        self.program(n << 20 | 2 << 12 | S0 << 7 | 0x73, EBREAK)
        self.command(1 << 18, want)
        value = self.reg(S0)
        self.set_reg(S0, saved)
        return value

    def set_csr(self, n, value):
        saved = self.reg(S0)
        self.program(n << 20 | S0 << 15 | 1 << 12 | 0x73, EBREAK)
        self.set_data(value)
        self.command(3 << 20 | 1 << 18 | 1 << 17 | 1 << 16 | 0x1000 + S0)
        self.set_reg(S0, saved)

    def load(self, addr, want=0):
        s0, s1 = self.reg(S0), self.reg(S1)
        self.program(S0 << 15 | 3 << 12 | S1 << 7 | 0x03, EBREAK)  # ld s1, 0(s0)
        self.set_data(addr)
        self.command(3 << 20 | 1 << 18 | 1 << 17 | 1 << 16 | 0x1000 + S0, want)
        value = self.reg(S1)
        self.set_reg(S0, s0)
        self.set_reg(S1, s1)
        return value

    def store(self, addr, data):
        """Whole doublewords, by the way that debuggers write blocks: `abstractauto`."""
        s0, s1 = self.reg(S0), self.reg(S1)
        self.set_reg(S0, addr)
        self.program(S1 << 20 | S0 << 15 | 3 << 12 | 0x23,  # sd s1, 0(s0)
                     8 << 20 | S0 << 15 | S0 << 7 | 0x13,   # addi s0, s0, 8
                     0x0000100f, EBREAK)                    # fence.i
        words = struct.unpack(f"<{len(data) // 8}Q", data)
        self.set_data(words[0])
        self.command(3 << 20 | 1 << 18 | 1 << 17 | 1 << 16 | 0x1000 + S1)
        self.write(ABSTRACTAUTO, 1)
        for word in words[1:]:
            self.write(DATA0 + 1, word >> 32)
            self.write(DATA0, word & 0xffffffff)
        self.write(ABSTRACTAUTO, 0)
        assert self.error() == 0
        assert self.reg(S0) == addr + len(data)
        self.set_reg(S0, s0)
        self.set_reg(S1, s1)

    def stopped(self, hart=0):
        """Waits until it has halted, and returns why and where."""
        self.control(hart)
        self.wait("allhalted")
        return self.csr(DCSR) >> 6 & 7, self.csr(DPC)

    def go_to(self, pc, hart=0, step=False, priv=3):
        self.control(hart)
        self.set_csr(DPC, pc)
        self.set_csr(DCSR, 0xb000 | step << 2 | priv)
        self.resume(hart)

    def step(self, hart=0):
        self.set_csr(DCSR, 0xb004 | self.csr(DCSR) & 3)
        self.resume(hart)
        cause, pc = self.stopped(hart)
        assert cause == BY_STEP, f"halted for cause {cause}"
        return pc

    def trigger(self, n, kind=0, addr=0):
        self.set_csr(TSELECT, n)
        self.set_csr(TDATA2, addr)
        self.set_csr(TDATA1, 6 << 60 | 1 << 59 | 1 << 12 | (ALL_MODES | kind if kind else 0))


def equal(got, want):
    assert got == want, f"got {got:#x}, not {want:#x}" if isinstance(got, int) else f"got {got}, not {want}"


# ------------------------------------------------------------------ tests, in order

def test_transport(d, at, harts):
    d.jtag.scan(IR_IDCODE, 0, 32)
    equal(d.jtag.scan(IR_IDCODE, 0, 32), 0x13631093)
    dtmcs = d.jtag.scan(IR_DTMCS, 0, 32)
    equal((dtmcs & 15, dtmcs >> 4 & 63, dtmcs >> 10 & 3), (1, 7, 0))
    equal(d.read(DMCONTROL) & 1, 0)
    d.write(DMCONTROL, 1)
    equal(d.read(DMCONTROL), 1)
    d.write(DMCONTROL, 0x03ffffc1)
    equal(d.read(DMCONTROL) >> 16 & 0x3ff, 3)
    equal(d.status()["allnonexistent"], 1)
    for hart in range(4):
        d.control(hart)
        equal(d.status()["anynonexistent"], int(hart >= harts))
    d.control()
    s = d.status()
    equal((s["version"], s["allrunning"], s["anyhalted"], s["allhavereset"]), (3, 1, 0, 1))
    d.control(ack=1)
    equal(d.status()["anyhavereset"], 0)
    # An access asked for before the last has ended is not made, nor any after it.
    d.jtag.idle = 0
    d.jtag.scan(IR_DMI, 0x21 << 34 | 0x5a5a << 2 | 2, 41, read=False)
    overrun = d.jtag.scan(IR_DMI, 0x21 << 34 | 0x1111 << 2 | 2, 41) & 3
    d.jtag.idle = 8
    d.jtag.scan(IR_DTMCS, 1 << 16, 32)
    equal(d.jtag.scan(IR_DTMCS, 0, 32) >> 10 & 3, 0)
    if overrun:
        equal(d.read(0x21), 0x5a5a)


def test_commands(d, at, harts):
    d.control()
    d.command(3 << 20 | 1 << 17 | 0x1008, NOT_HALTED)
    d.halt()
    equal(d.csr(DCSR) >> 6 & 7, BY_REQUEST)
    for i in range(8):
        d.write(PROGBUF + i, 0x01010101 * i)
    d.set_data(0x0123456789abcdef)
    equal([d.read(PROGBUF + i) for i in range(8)], [0x01010101 * i for i in range(8)])
    equal(d.data(), 0x0123456789abcdef)
    for n in range(1, 32):
        d.set_reg(n, 0x1111111111111111 * (n % 15) + n)
    for n in range(1, 32):
        equal(d.reg(n), 0x1111111111111111 * (n % 15) + n)
    equal(d.reg(0), 0)
    d.set_reg(5, 0x80000001, size=2)
    equal(d.reg(5), 0xffffffff80000001)
    d.set_data(M64)
    equal(d.reg(5, size=2), 0xffffffff80000001)  # data1 is left alone
    # A CSR, a wrong size and a wrong type are not supported, and an error lasts.
    d.command(3 << 20 | 1 << 17 | 0x0301, UNSUPPORTED)
    d.command(4 << 20 | 1 << 17 | 0x1005, UNSUPPORTED)
    d.command(1 << 24, UNSUPPORTED)
    d.write(COMMAND, 1 << 24)
    d.write(COMMAND, 3 << 20 | 1 << 17 | 1 << 16 | 0x1005)
    equal(d.error(), UNSUPPORTED)
    equal(d.reg(5), 0xffffffff80000001)
    # Floating-point registers, once they are on.
    d.set_csr(MSTATUS, 0)
    d.command(3 << 20 | 1 << 17 | 0x1021, EXCEPTION)
    d.set_csr(MSTATUS, 0x6000)
    d.set_reg(33, 0x400921fb54442d18)
    d.set_reg(63, 0x3ff0000000000000)
    equal((d.reg(33), d.reg(63), d.reg(1)), (0x400921fb54442d18, 0x3ff0000000000000, 0x1111111111111112))
    # An exception ends a program and changes no CSR.
    d.set_csr(MEPC, 0x1234)
    d.set_csr(MCAUSE, 7)
    d.load(0x40000000, EXCEPTION)
    d.program(0xffffffff)
    d.command(1 << 18, EXCEPTION)
    d.program(0x00000073)
    d.command(1 << 18, EXCEPTION)
    equal((d.csr(MEPC), d.csr(MCAUSE)), (0x1234, 7))
    d.csr(0x7b2, EXCEPTION)
    d.csr(0x800, EXCEPTION)
    # A WFI does not wait. A program that never ends is busy.
    d.program(0x10500073)
    d.command(1 << 18)
    equal(d.csr(MHARTID), 0)
    equal(d.csr(MISA) >> 62, 2)


def test_memory(d, at, harts):
    d.store(at["base"], at["image"])
    for i in (0, 8, len(at["image"]) - 8):
        equal(d.load(at["base"] + i), struct.unpack_from("<Q", at["image"], i)[0])
    # MPRV does nothing in debug mode, though what is behind it is not mapped.
    d.set_csr(SATP, 8 << 60 | at["buffer"] >> 12)
    d.set_csr(MSTATUS, 1 << 17)
    equal(d.load(at["watched"]), 0x1122334455667788)
    d.set_csr(MSTATUS, 0)
    d.set_csr(SATP, 0)


def test_run(d, at, harts):
    for hart in range(harts):
        d.control(hart)
        d.wait("allhalted") if hart == 0 else d.halt(hart)
        d.trigger(0)
        d.trigger(1)
        d.set_reg(S2, 0)
        d.go_to(at["_start"], hart)
    for hart in range(harts):
        d.halt(hart)
        equal(d.csr(MHARTID), hart)
        first = d.reg(S2)
        assert first > 0
        counted = d.csr(MINSTRET), d.csr(MCYCLE)
        equal((d.csr(MINSTRET), d.csr(MCYCLE)), counted)
        assert d.csr(DPC) >= at["base"]
        d.resume(hart)
        d.halt(hart)
        assert d.reg(S2) > first
        assert d.csr(MINSTRET) > counted[0]


def test_step(d, at, harts):
    d.go_to(at["steps"], step=True)
    equal(d.stopped(), (BY_STEP, at["step_branch"]))
    equal(d.reg(A0), 1)
    # An interrupt that is pending waits, in debug mode and for the step.
    d.set_csr(MIP, 1 << 1)
    d.set_csr(MIE, 1 << 1)
    d.set_csr(MSTATUS, 1 << 3)
    before = d.csr(MINSTRET)
    equal(d.step(), at["step_target"])
    equal(d.csr(MINSTRET), before + 1)
    d.trigger(0, EXECUTE, at["handler"])
    d.set_csr(DCSR, 0xb003)
    d.resume()
    equal(d.stopped(), (BY_TRIGGER, at["handler"]))
    equal((d.csr(MCAUSE), d.csr(MEPC)), (1 << 63 | 1, at["step_target"]))
    d.trigger(0)
    d.set_csr(MIP, 0)
    d.set_csr(DPC, at["step_target"])
    equal(d.step(), at["step_ecall"])
    equal(d.step(), at["handler"])
    equal(d.csr(MCAUSE), 11)
    d.step()
    d.step()
    d.step()
    equal(d.step(), at["step_after"])
    d.set_csr(MIE, 0)
    equal(d.step(), at["step_wfi"])
    equal(d.step(), at["step_wfi"] + 4)
    equal(d.step(), at["step_wfi"] + 6)
    equal(d.step(), at["step_wfi"] + 8)
    equal(d.reg(A0), 4)
    equal(d.step(), at["handler"])
    d.step(), d.step(), d.step()
    for _ in range(3):
        equal(d.step(), at["step_end"])


def test_breakpoints(d, at, harts):
    d.set_csr(TSELECT, 1)
    d.set_csr(TSELECT, 2)  # there is none, so this does nothing
    equal(d.csr(TSELECT), 1)
    d.trigger(0, EXECUTE, at["work"])
    equal(d.csr(TDATA1), 6 << 60 | 1 << 59 | 1 << 12 | ALL_MODES | EXECUTE)
    d.trigger(1, EXECUTE, at["amo_here"])
    d.set_reg(S2, 0)
    d.go_to(at["loop"])
    equal(d.stopped(), (BY_TRIGGER, at["work"]))
    equal((d.reg(S2), d.reg(A0)), (1, 1))
    d.trigger(0)
    d.resume()
    equal(d.stopped(), (BY_TRIGGER, at["amo_here"]))
    equal(d.reg(A0), 3)
    d.trigger(1)
    # One in software.
    old = d.load(at["work"])
    d.store(at["work"], struct.pack("<Q", old & ~0xffffffff | EBREAK))
    d.resume()
    equal(d.stopped(), (BY_EBREAK, at["work"]))
    # Without `ebreakm` it is an ordinary trap.
    d.set_csr(DCSR, 3)
    d.trigger(0, EXECUTE, at["handler"])
    d.resume()
    equal(d.stopped(), (BY_TRIGGER, at["handler"]))
    equal((d.csr(MCAUSE), d.csr(MEPC)), (3, at["work"]))
    d.trigger(0)
    d.store(at["work"], struct.pack("<Q", old))


def test_watchpoints(d, at, harts):
    for kind, addr, where in [
            (LOAD, "watched", ["load_here", "amo_here"]), (STORE, "watched", ["amo_here"]),
            (STORE, "stored", ["store_here"]), (LOAD | STORE, "stored", ["store_here"])]:
        d.trigger(1, kind, at[addr])
        d.store(at["watched"], bytes(16))
        d.go_to(at["loop"])
        for label in where:
            equal(d.stopped(), (BY_TRIGGER, at[label]))
            # It has not been done yet.
            equal(d.load(at["stored"]) == 0, label != "amo_here")
            equal(d.load(at["watched"]), 0)
            d.trigger(1)
            equal(d.step(), at[label] + 4)
            d.trigger(1, kind, at[addr])
            d.set_csr(DCSR, 0xb003)
            d.resume()
        d.halt()
        d.trigger(1)


def test_other_modes(d, at, harts):
    d.go_to(at["to_user"])
    for _ in range(20):
        d.halt()
        if d.csr(DCSR) & 3 == 0:
            break
        d.resume()
    user = at["user_loop"] - 0x40000000
    equal(d.csr(DCSR) & 3, 0)
    assert d.csr(DPC) in (user, user + 4)
    equal(d.load(at["watched"] + 8), d.load(at["watched"] + 8))
    counted = d.reg(S3)
    d.trigger(0, EXECUTE, user + 4)
    d.resume()
    equal(d.stopped(), (BY_TRIGGER, user + 4))
    d.trigger(0)
    equal(d.step(), user)
    equal(d.csr(DCSR) & 3, 0)
    assert d.reg(S3) >= counted
    # Going back to less than M-mode clears MPRV, as MRET does.
    d.set_csr(MSTATUS, 1 << 17)
    d.step()
    equal(d.csr(MSTATUS) >> 17 & 1, 0)
    d.set_csr(SATP, 0)
    # Asleep.
    d.go_to(at["asleep"])
    d.halt()
    equal(d.stopped(), (BY_REQUEST, at["asleep"] + 8))


def test_busy(d, at, harts):
    d.program(0x0000006f)  # j .
    d.write(COMMAND, 1 << 18)
    equal(d.read(ABSTRACTCS) >> 12 & 1, 1)
    d.write(DATA0, 1)
    equal(d.read(ABSTRACTCS) >> 8 & 7, BUSY)
    # Only a reset ends that one.
    d.control(ndmreset=1)
    equal(d.status()["allunavail"], 1)
    d.control()
    d.wait("allrunning")
    equal(d.status()["allhavereset"], 1)
    d.write(ABSTRACTCS, 7 << 8)
    d.halt()
    equal(d.error(), 0)
    d.reg(1)


def test_reset(d, at, harts):
    d.set_csr(MIE, 1 << 1)
    d.control(extra=1 << 3)
    d.control(ndmreset=1)
    d.control()
    d.wait("allhalted")
    equal(d.stopped(), (BY_RESET, 0x1000))
    equal((d.csr(MIE), d.csr(MCAUSE), d.csr(MINSTRET)), (0, 0, 0))
    d.control(extra=1 << 2)
    d.resume()
    d.control(ndmreset=1)
    d.control()
    d.wait("allrunning")
    # The memory has gone through this, as it does on the board unless that is reprogrammed.
    d.halt()


def test_harts(d, at, harts):
    if harts == 1:
        return
    d.store(at["base"], at["image"])
    d.halt(1)
    # Both at once, through the window.
    d.write(HAWINDOW, 3)
    equal(d.read(HAWINDOW), 3)
    for hart in range(2):
        d.control(hart)
        d.set_csr(DPC, at["_start"])
    d.control(hasel=1, resumereq=1)
    d.wait("allresumeack")
    equal(d.status()["allrunning"], 1)
    d.control(1, haltreq=1)
    d.wait("allhalted")
    d.control(1, hasel=1)
    s = d.status()
    equal((s["anyhalted"], s["allhalted"], s["anyrunning"], s["allrunning"]), (1, 0, 1, 0))
    # One halts while the other runs, and sees what that writes.
    d.control(1)
    first = d.load(at["counters"])
    assert d.load(at["counters"]) > first
    d.control(0)
    d.command(3 << 20 | 1 << 17 | 0x1008, NOT_HALTED)
    # In a group, what halts one halts both.
    for hart in range(2):
        d.control(hart)
        d.write(DMCS2, 1 << 2 | 2)
        equal(d.read(DMCS2), 1 << 2)
    d.write(DMCS2, 2 << 2 | 2)
    equal(d.read(DMCS2), 1 << 2)
    d.resume(1)
    d.halt(0)
    equal(d.stopped(1)[0], BY_GROUP)
    d.trigger(0, EXECUTE, at["work"])
    d.control(0)
    d.trigger(0)
    d.control(hasel=1, hart=0, resumereq=1)
    equal(d.stopped(1), (BY_TRIGGER, at["work"]))
    equal(d.stopped(0)[0], BY_GROUP)
    # But one can be resumed alone.
    d.control(1)
    d.trigger(0)
    d.resume(1)
    d.control(1)
    equal(d.status()["allrunning"], 1)
    d.control(0)
    equal(d.status()["allhalted"], 1)
    equal(d.step(0) >= at["base"], True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--harts", type=int, default=1)
    parser.add_argument("--vcd")
    parser.add_argument("--only", help="a test's name; those that it needs are not run")
    parser.add_argument("sim")
    parser.add_argument("elf")
    args = parser.parse_args()
    program = Program(args.elf)
    at = dict(program.symbols, base=program.base, image=bytes(program.image).ljust(
        len(program.image) + 7 & ~7, b"\0"))
    at["stored"] = at["watched"] + 8

    sim = subprocess.Popen([args.sim, "--jtag", "0"] + (["--vcd", args.vcd] if args.vcd else []),
                           stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    failed = 0
    try:
        port = int(re.search(rb"port (\d+)", sim.stderr.readline())[1])
        debugger = Debugger(Jtag(port))
        tests = [(n[5:], f) for n, f in globals().items() if n.startswith("test_")]
        for name, function in tests:
            if args.only not in (None, name):
                continue
            try:
                function(debugger, at, args.harts)
                print(f"pass  {name}")
            except (AssertionError, OSError):
                sys.stdout.flush()
                print(f"FAIL  {name}")
                traceback.print_exc()
                failed += 1
                break  # the next would start from who knows where
    finally:
        sim.stdin.close()
        sim.wait(timeout=60)
    sys.exit(failed != 0)


if __name__ == "__main__":
    main()
