//! A desktop viewer of the RTL core's pipeline: it runs the Verilated core of `rtl/` cycle
//! by cycle, and shows what is in each stage, what holds it up, the registers, memory, what made
//! it trap, what the bits of its CSRs mean, what its cycles went to, what the caches, TLBs and
//! branch predictors hold, and how a line moves between the caches.

pub mod app;
pub mod costs;
pub mod csrs;
pub mod disasm;
pub mod lines;
pub mod memory;
pub mod names;
mod os;
pub mod paging;
pub mod program;
pub mod ram;
pub mod sim;
mod source;
pub mod symbols;
pub mod traps;
pub mod words;
