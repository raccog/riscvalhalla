//! The memory behind the caches, which reads and writes whole lines.

#[cfg(feature = "probe")]
use std::collections::HashMap;
use std::collections::VecDeque;

use super::model::{SystemInputs, SystemOutputs};
use crate::bus::Bus;

const LINE_WORDS: u64 = 8;

/// The most reads that the L2 cache has under way.
const MAX_READS: usize = 2;

#[derive(Clone)]
struct Read {
    addr: u64,
    /// Doublewords answered so far.
    words: u64,
    /// The first cycle in which it can be answered.
    due: u64,
}

/// It starts as a copy of the RAM on a `Bus`, and then sees only what the caches
/// write back.
pub struct LineMemory {
    ranges: Vec<(u64, Vec<u8>)>,
    /// Cycles from a request to the first doubleword read, and from the last
    /// one written until the next can be.
    latency: u64,
    now: u64,
    under_way: VecDeque<Read>,
    words_written: u64,
    write_due: u64,
    pub reads: u64,
    pub writes: u64,
    /// What was there before it was written, if anyone wants to go back.
    #[cfg(feature = "probe")]
    pub(super) overwritten: Option<HashMap<u64, u64>>,
}

/// All of it but its contents.
#[cfg(feature = "probe")]
pub struct SavedMemory {
    now: u64,
    under_way: VecDeque<Read>,
    words_written: u64,
    write_due: u64,
    reads: u64,
    writes: u64,
}

impl LineMemory {
    pub fn new(bus: &Bus, latency: u64) -> Self {
        let copy = |(base, size): (u64, u64)| {
            let mut data = vec![0; size as usize];
            bus.dma_read_bytes(base, &mut data)
                .expect("RAM that cannot be read");
            (base, data)
        };
        Self {
            ranges: bus.ram_ranges().into_iter().map(copy).collect(),
            latency: latency.max(1),
            now: 0,
            under_way: VecDeque::new(),
            words_written: 0,
            write_due: 0,
            reads: 0,
            writes: 0,
            #[cfg(feature = "probe")]
            overwritten: None,
        }
    }

    #[cfg(feature = "probe")]
    pub fn save(&self) -> SavedMemory {
        // With all fields, so that a new one is not forgotten.
        let Self {
            ranges: _,
            latency: _,
            now,
            ref under_way,
            words_written,
            write_due,
            reads,
            writes,
            overwritten: _,
        } = *self;
        SavedMemory {
            now,
            under_way: under_way.clone(),
            words_written,
            write_due,
            reads,
            writes,
        }
    }

    /// Puts back what `save` returned, and what was overwritten since.
    #[cfg(feature = "probe")]
    pub fn restore(&mut self, saved: &SavedMemory, overwritten: &HashMap<u64, u64>) {
        for (&addr, old) in overwritten {
            self.bytes(addr).unwrap().copy_from_slice(&old.to_le_bytes());
        }
        self.now = saved.now;
        self.under_way.clone_from(&saved.under_way);
        self.words_written = saved.words_written;
        self.write_due = saved.write_due;
        self.reads = saved.reads;
        self.writes = saved.writes;
    }

    fn bytes(&mut self, addr: u64) -> Option<&mut [u8]> {
        self.ranges.iter_mut().find_map(|(base, data)| {
            let offset = addr.checked_sub(*base)? as usize;
            data.get_mut(offset..offset.checked_add(8)?)
        })
    }

    pub fn read(&mut self, addr: u64) -> Option<u64> {
        let bytes = self.bytes(addr)?;
        Some(u64::from_le_bytes((&*bytes).try_into().unwrap()))
    }

    /// What it answers in this cycle, unless it stalls.
    pub fn drive(&mut self, inputs: &mut SystemInputs, stall: bool) {
        inputs.mem_req_ready = self.under_way.len() < MAX_READS && !stall;
        inputs.mem_wready = self.now >= self.write_due && !stall;
        inputs.mem_rvalid = false;
        if let Some(&Read { addr, words, due }) = self.under_way.front()
            && self.now >= due
            && !stall
        {
            // From the doubleword asked for on, and round.
            let word = (addr / 8 + words) % LINE_WORDS;
            let data = self.read((addr & !63) + 8 * word);
            inputs.mem_rvalid = true;
            inputs.mem_rerr = data.is_none();
            // Nobody may use this.
            inputs.mem_rdata = data.unwrap_or(0xbad0_bad0_bad0_bad0);
        }
    }

    /// Takes in what the caches asked for in that cycle.
    pub fn update(&mut self, inputs: &SystemInputs, outputs: &SystemOutputs) -> Result<(), String> {
        self.now += 1;
        if inputs.mem_rvalid {
            let read = &mut self.under_way[0];
            read.words += 1;
            if read.words == LINE_WORDS {
                self.under_way.pop_front();
            }
        }
        if outputs.mem_req_valid && inputs.mem_req_ready {
            let addr = outputs.mem_req_addr;
            if self.words_written != 0 && outputs.mem_waddr == addr & !63 {
                return Err(format!("{addr:#x} is read while it is being written"));
            }
            self.reads += 1;
            self.under_way.push_back(Read {
                addr,
                words: 0,
                due: self.now + self.latency - 1,
            });
        }
        if outputs.mem_wvalid && inputs.mem_wready {
            let at = outputs.mem_waddr + 8 * self.words_written;
            if self.under_way.iter().any(|r| r.addr & !63 == outputs.mem_waddr) {
                return Err(format!("{at:#x} is written while it is being read"));
            }
            let bytes = self.bytes(at).ok_or(format!(
                "a line was written back to {at:#x}, where there is no RAM"
            ))?;
            #[cfg(feature = "probe")]
            let old = u64::from_le_bytes((&*bytes).try_into().unwrap());
            bytes.copy_from_slice(&outputs.mem_wdata.to_le_bytes());
            #[cfg(feature = "probe")]
            if let Some(overwritten) = &mut self.overwritten {
                overwritten.entry(at).or_insert(old);
            }
            self.words_written = (self.words_written + 1) % LINE_WORDS;
            if self.words_written == 0 {
                self.writes += 1;
                self.write_due = self.now + self.latency - 1;
            }
        }
        Ok(())
    }
}
