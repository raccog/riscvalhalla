//! Kept with the hart's checkpoints so replay also restores partially
//! recorded calls and tag ranges. No sampling at screen refresh time.

use std::collections::VecDeque;
use std::rc::Rc;

use abi::operation;
use riscvalhalla::commit::{CBO_MASK, CBO_ZERO, Commit};
use riscvalhalla::csr::SATP;
use riscvalhalla::decode::{Instr, OPCODE_AMO, OPCODE_LOAD, OPCODE_STORE};
use riscvalhalla::rtl::probe::{Probe, Stage};
use riscvalhalla::tagging::TAG_MISMATCH;
use riscvalhalla::{Bus, Exception};

use super::{Kernel, Snapshot, TAGS, word};
use crate::paging::{Space, Table};
use crate::sim::Registers;
use crate::words::cause_name;

#[derive(Default, Clone)]
pub(crate) struct Events {
    previous: Option<u64>,
    reason: Option<String>,
    retype: Option<Retype>,
    pub allocations: Rc<VecDeque<Allocation>>,
    pub choices: Rc<VecDeque<Choice>>,
    pub faults: Rc<VecDeque<Fault>>,
    pub tags: Rc<VecDeque<Tags>>,
}

#[derive(Clone)]
struct Retype {
    thread: u64,
    pc: u64,
    slot: u64,
    pages: u64,
}

#[derive(Clone)]
pub struct Allocation {
    pub cycle: u64,
    pub thread: u64,
    pub kind: String,
    pub slot: u64,
    pub pa: u64,
    pub pages: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub cycle: u64,
    pub from: Option<u64>,
    pub to: u64,
    pub urgent: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tags {
    pub cycle: u64,
    pub thread: u64,
    pub address: u64,
    pub bytes: u64,
    pub tag: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub cycle: u64,
    pub thread: u64,
    pub pc: u64,
    pub pointer: Option<u64>,
    pub mismatch: Option<(u64, u64)>,
}

// stval has only the software-check code. Recover the effective pointer
// from the expanded instruction and check every granule it touches before
// the program can lose its address space.
fn fault(k: &Kernel, bus: &Bus, cycle: u64, c: &Commit, probe: &Probe) -> Fault {
    let t = k.running(bus, c.hart);
    let insn = Instr(probe.stage(Stage::Commit).insn);
    let base = probe.x[insn.rs1()];
    let size = 1 << (insn.funct3() & 3);
    let access = match insn.opcode() {
        OPCODE_LOAD => Some((base.wrapping_add_signed(insn.imm_i()), size)),
        OPCODE_STORE => Some((base.wrapping_add_signed(insn.imm_s()), size)),
        OPCODE_AMO => Some((base, size)),
        _ if c.insn & CBO_MASK == CBO_ZERO => Some((base & !63, 64)),
        _ if c.insn & 0xff00_7fff == 0x8600_4073 => {
            Some((base & !15, 16 * (1 + insn.rs2() as u64)))
        }
        _ => None,
    };
    let mismatch = access.and_then(|(pointer, bytes)| {
        let space = word(bus, t.wrapping_add(k.space));
        let mut regs = Registers::default();
        regs.csrs
            .insert(SATP, word(bus, space.wrapping_add(k.satp)));
        let table = Table::of(&regs, Space::Paged).ok()?;
        let start = pointer & ((1 << 57) - 1);
        for va in (start & !15..start + bytes).step_by(16) {
            let tags = table
                .walk(TAGS + va / 32, |pa| Some(word(bus, pa)))
                .end
                .ok()?;
            let mut byte = [0];
            bus.dma_read_bytes(tags.pa, &mut byte).ok()?;
            let shift = if va & 16 == 0 { 0 } else { 4 };
            let tag = u64::from(byte[0] >> shift & 15);
            if tag != pointer >> 60 {
                return Some((va, tag));
            }
        }
        None
    });
    Fault {
        cycle,
        thread: k.thread_id(bus, t),
        pc: c.pc,
        pointer: access.map(|a| a.0),
        mismatch,
    }
}

fn record<T: Clone>(history: &mut Rc<VecDeque<T>>, event: T) {
    let history = Rc::make_mut(history);
    if history.len() == 256 {
        history.pop_front();
    }
    history.push_back(event);
}

impl Events {
    pub fn observe(&mut self, k: &Kernel, bus: &Bus, cycle: u64, c: &Commit, probe: &Probe) {
        let running = || k.running(bus, c.hart);
        let current = || k.thread_id(bus, running());
        if let Some(trap) = c.trap {
            if c.privilege == 0 {
                self.previous = Some(current());
                self.reason = Some(
                    if !trap.interrupt && trap.cause == Exception::UEcall as u64 {
                        if probe.x[17] == operation::UNTYPED_RETYPE as u64
                            && (1..64).contains(&probe.x[12])
                        {
                            self.retype = Some(Retype {
                                thread: running(),
                                pc: c.pc,
                                slot: probe.x[12],
                                pages: probe.x[13],
                            });
                        }
                        operation_name(probe.x[17])
                    } else if !trap.interrupt
                        && trap.cause == Exception::SoftwareCheck as u64
                        && trap.tval == TAG_MISMATCH
                    {
                        record(&mut self.faults, fault(k, bus, cycle, c, probe));
                        "Tag fault".into()
                    } else {
                        cause_name(trap.interrupt, trap.cause as u8).into()
                    },
                );
            }
            return;
        }
        if c.stores.is_empty() {
            return;
        }
        // When unlock advances the ticket, next() has finished picking a
        // thread or putting the core to sleep. Ignore the boot-time BSS clear.
        if c.privilege == 1
            && c.stores
                .iter()
                .any(|s| s.vaddr == k.lock.wrapping_add(k.serving))
        {
            // Retype may fail or restart after clearing just a few pages.
            // Only a successful return advances the PC and clears a0.
            if let Some(call) = self.retype.take() {
                let s = Snapshot::new(k, bus);
                let context = call.thread.wrapping_add(k.context);
                let table = s.get(call.thread, k.table);
                if s.id(call.thread) == self.previous.unwrap_or(0)
                    && s.get(context, k.pc) == call.pc.wrapping_add(4)
                    && s.get(context, k.registers + 10 * 8) == 0
                    && let Some(cap) = s.cap(table.wrapping_add(call.slot * 64))
                {
                    record(
                        &mut self.allocations,
                        Allocation {
                            cycle,
                            thread: s.id(call.thread),
                            slot: call.slot,
                            kind: cap.kind.into(),
                            pa: cap.target,
                            pages: call.pages,
                        },
                    );
                }
            }
            let thread = running();
            let to = k.thread_id(bus, thread);
            let reason = self.reason.take().unwrap_or_else(|| match self.previous {
                None => "Dispatch".into(),
                _ => "Wake / reschedule".into(),
            });
            record(
                &mut self.choices,
                Choice {
                    cycle,
                    from: self.previous.replace(to),
                    to,
                    reason,
                    urgent: thread != 0 && word(bus, thread.wrapping_add(k.priority)) & 1 != 0,
                },
            );
        }
        // SETTAG writes up to sixteen 16-byte granules. The heap uses
        // consecutive SETTAGs for a block and clears them on free.
        if c.privilege == 0 && c.insn & 0xff00_7fff == 0x8200_4073 {
            let pointer = probe.x[Instr(c.insn).rs1()];
            let address = pointer & ((1 << 57) - 1) & !15;
            let tag = pointer >> 60;
            let thread = current();
            let bytes = 16 * (1 + u64::from(c.insn >> 20 & 15));
            if let Some(last) = Rc::make_mut(&mut self.tags).back_mut()
                && last.thread == thread
                && last.tag == tag
                && last.address + last.bytes == address
            {
                last.bytes += bytes;
                last.cycle = cycle;
            } else {
                record(
                    &mut self.tags,
                    Tags {
                        cycle,
                        thread,
                        address,
                        tag,
                        bytes,
                    },
                );
            }
        }
    }
}

// a7 at ECALL, per kernel/abi. Keep the number for unfamiliar operations.
fn operation_name(number: u64) -> String {
    match number as usize {
        operation::CAP_TABLE_COPY => "Copy capability",
        operation::CAP_TABLE_MOVE => "Move capability",
        operation::CAP_TABLE_DELETE => "Delete capability",
        operation::CAP_TABLE_REVOKE => "Revoke",
        operation::CAP_TABLE_INSPECT => "Inspect capability",
        operation::CAP_TABLE_LABEL => "Label endpoint",
        operation::THREAD_EXIT => "Exit",
        operation::THREAD_START => "Start thread",
        operation::THREAD_YIELD => "Yield",
        operation::THREAD_BIND => "Bind notification",
        operation::UNTYPED_RETYPE => "Retype",
        operation::FRAME_MAP => "Map frame",
        operation::FRAME_UNMAP => "Unmap frame",
        operation::ENDPOINT_CALL => "Call",
        operation::ENDPOINT_RECEIVE => "Receive",
        operation::NOTIFICATION_SIGNAL => "Signal",
        operation::NOTIFICATION_WAIT => "Wait",
        operation::NOTIFICATION_SET_TIMER => "Set timer",
        operation::IRQ_BIND => "Bind interrupt",
        operation::IRQ_ACKNOWLEDGE => "Acknowledge interrupt",
        operation::REPLY_SEND => "Reply",
        operation::REPLY_SEND_AND_RECEIVE => "Reply and receive",
        _ => return format!("System call {number:#x}"),
    }
    .into()
}
