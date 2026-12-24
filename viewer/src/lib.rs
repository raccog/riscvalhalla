//! A desktop viewer of the RTL core's pipeline: it runs the Verilated core of `rtl/` cycle
//! by cycle, and shows what is in each stage, what holds it up, and the registers.

pub mod app;
pub mod disasm;
pub mod sim;
pub mod symbols;
pub mod words;
