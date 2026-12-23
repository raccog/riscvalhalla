//! The memory behind the caches, which reads and writes whole lines.

use super::model::{SystemInputs, SystemOutputs};
use crate::bus::Bus;

const LINE_WORDS: u64 = 8;

#[derive(Clone, Copy)]
enum State {
    Idle,
    Reading { addr: u64, word: u64, wait: u64 },
    Writing { addr: u64, word: u64 },
    Recovering { wait: u64 },
}

/// It starts as a copy of the RAM on a `Bus`, and then sees only what the caches
/// write back.
pub struct LineMemory {
    ranges: Vec<(u64, Vec<u8>)>,
    /// Cycles from a request to the first doubleword read, and from the last
    /// one written until the next request.
    latency: u64,
    state: State,
    pub reads: u64,
    pub writes: u64,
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
            state: State::Idle,
            reads: 0,
            writes: 0,
        }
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
        inputs.mem_req_ready = matches!(self.state, State::Idle) && !stall;
        inputs.mem_wready = matches!(self.state, State::Writing { .. }) && !stall;
        inputs.mem_rvalid = false;
        if let State::Reading {
            addr,
            word,
            wait: 0,
        } = self.state
            && !stall
        {
            let data = self.read(addr + 8 * word);
            inputs.mem_rvalid = true;
            inputs.mem_rerr = data.is_none();
            // Nobody may use this.
            inputs.mem_rdata = data.unwrap_or(0xbad0_bad0_bad0_bad0);
        }
    }

    /// Takes in what the caches asked for in that cycle.
    pub fn update(&mut self, inputs: &SystemInputs, outputs: &SystemOutputs) -> Result<(), String> {
        self.state = match self.state {
            State::Idle if outputs.mem_req_valid && inputs.mem_req_ready => {
                let addr = outputs.mem_req_addr;
                if outputs.mem_req_we {
                    self.writes += 1;
                    State::Writing { addr, word: 0 }
                } else {
                    self.reads += 1;
                    let wait = self.latency - 1;
                    State::Reading {
                        addr,
                        word: 0,
                        wait,
                    }
                }
            }
            State::Reading {
                addr,
                word,
                wait: 0,
            } if inputs.mem_rvalid => {
                if word == LINE_WORDS - 1 {
                    State::Idle
                } else {
                    State::Reading {
                        addr,
                        word: word + 1,
                        wait: 0,
                    }
                }
            }
            State::Reading { addr, word, wait } => State::Reading {
                addr,
                word,
                wait: wait.saturating_sub(1),
            },
            State::Writing { addr, word } if outputs.mem_wvalid && inputs.mem_wready => {
                let at = addr + 8 * word;
                let bytes = self.bytes(at).ok_or(format!(
                    "a line was written back to {at:#x}, where there is no RAM"
                ))?;
                bytes.copy_from_slice(&outputs.mem_wdata.to_le_bytes());
                if word < LINE_WORDS - 1 {
                    State::Writing {
                        addr,
                        word: word + 1,
                    }
                } else {
                    State::Recovering {
                        wait: self.latency - 1,
                    }
                }
            }
            State::Recovering { wait: 0 } => State::Idle,
            State::Recovering { wait } => State::Recovering { wait: wait - 1 },
            state => state,
        };
        Ok(())
    }
}
