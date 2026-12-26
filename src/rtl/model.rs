//! The Verilated `rtl/tb/tb_top.sv`, through the C interface in `rtl/tb/dut.cpp`.

use std::ffi::{CString, c_char, c_void};
use std::path::Path;

#[cfg(feature = "probe")]
use super::contents::{Contents, HartContents, SharedContents};
#[cfg(feature = "probe")]
use super::lines::LineEvent;
#[cfg(feature = "probe")]
use super::probe::Probe;

/// Ways of each data cache.
pub const WAYS: usize = 4;

/// A hart's side of the inputs: what the testbench drives of its buses, and its
/// interrupt lines. Matches the struct in dut.cpp, as do the three below.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HartInputs {
    pub fence_i: bool,
    pub imem_req_valid: bool,
    pub imem_req_ready: bool,
    pub imem_resp_valid: bool,
    pub imem_resp_err: bool,
    pub dmem_req_valid: bool,
    pub dmem_req_we: bool,
    pub dmem_req_op: u8,
    pub dmem_req_be: u8,
    pub dmem_req_ready: bool,
    pub dmem_resp_valid: bool,
    pub dmem_resp_err: bool,
    pub irq_msi: bool,
    pub irq_mti: bool,
    pub irq_mei: bool,
    pub irq_sei: bool,
    pub imem_req_addr: u64,
    pub imem_resp_rdata: u64,
    pub dmem_req_addr: u64,
    pub dmem_req_wdata: u64,
    pub dmem_resp_rdata: u64,
}

/// Its buses, whoever drives them, and what it has retired.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HartOutputs {
    pub fence_i: bool,
    pub imem_req_valid: bool,
    pub imem_req_ready: bool,
    pub imem_resp_valid: bool,
    pub imem_resp_err: bool,
    pub dmem_req_valid: bool,
    pub dmem_req_ready: bool,
    pub dmem_req_we: bool,
    pub dmem_req_op: u8,
    pub dmem_req_be: u8,
    pub dmem_resp_valid: bool,
    pub dmem_resp_err: bool,
    pub dmem_resp_sc_fail: bool,
    pub dmem_resp_walk: bool,
    pub dmem_resp_tag: bool,
    pub sleeping: bool,
    pub retire_valid: bool,
    pub retire_priv: u8,
    pub retire_next_priv: u8,
    pub retire_trap: bool,
    pub retire_trap_irq: bool,
    pub retire_trap_cause: u8,
    pub retire_rd_we: bool,
    pub retire_rd: u8,
    pub retire_store: bool,
    pub retire_store_len: u8,
    pub retire_irq_lines: u8,
    pub retire_frd_we: bool,
    pub retire_insn: u32,
    pub imem_req_addr: u64,
    pub imem_resp_rdata: u64,
    pub dmem_req_addr: u64,
    pub dmem_req_wdata: u64,
    pub dmem_resp_rdata: u64,
    pub retire_pc: u64,
    pub retire_next_pc: u64,
    pub retire_trap_tval: u64,
    pub retire_rd_data: u64,
    pub retire_store_addr: u64,
    pub retire_store_data: u64,
    pub retire_mtime: u64,
    pub retire_frd_data: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemInputs {
    pub mem_req_ready: bool,
    pub mem_rvalid: bool,
    pub mem_rerr: bool,
    pub mem_wready: bool,
    pub io_req_ready: bool,
    pub io_resp_valid: bool,
    pub io_resp_err: bool,
    pub mem_rdata: u64,
    pub io_resp_rdata: u64,
    pub mtime: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemOutputs {
    pub mem_req_valid: bool,
    pub mem_wvalid: bool,
    pub io_req_valid: bool,
    pub io_req_fetch: bool,
    pub io_req_we: bool,
    pub io_req_be: u8,
    pub idle: bool,
    pub mem_req_addr: u64,
    pub mem_waddr: u64,
    pub mem_wdata: u64,
    pub io_req_addr: u64,
    pub io_req_wdata: u64,
}

/// Who drives the harts' buses, and who answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The cores, and the testbench.
    Bare,
    /// The cores, and their caches.
    Cached,
    /// The testbench, and the caches.
    Driven,
}

struct Functions {
    new: unsafe extern "C" fn(*const c_char, u64, u32, bool) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
    cycle: unsafe extern "C" fn(
        *mut c_void,
        *const SystemInputs,
        *const HartInputs,
        *mut SystemOutputs,
        *mut HartOutputs,
    ),
    csr: unsafe extern "C" fn(*mut c_void, u32, u32, *mut u64) -> u32,
    caches: unsafe extern "C" fn(*mut c_void, u32, *mut u8, *mut u32, *mut u64),
    l2: unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> u32,
    #[cfg(feature = "probe")]
    probe: unsafe extern "C" fn(*mut c_void, u32) -> *const Probe,
    #[cfg(feature = "probe")]
    lines: unsafe extern "C" fn(*mut c_void, *mut usize) -> *const LineEvent,
    #[cfg(feature = "probe")]
    contents: unsafe extern "C" fn(*mut c_void, *mut *const SharedContents) -> *const HartContents,
    #[cfg(feature = "probe")]
    save: unsafe extern "C" fn(*mut c_void, *mut usize) -> *const u8,
    #[cfg(feature = "probe")]
    restore: unsafe extern "C" fn(*mut c_void, *const u8, usize),
}

macro_rules! functions {
    ($new:ident, $free:ident, $cycle:ident, $csr:ident, $caches:ident, $l2:ident, $probe:ident, $lines:ident, $contents:ident, $save:ident, $restore:ident) => {{
        unsafe extern "C" {
            fn $new(vcd_path: *const c_char, reset_pc: u64, mode: u32, zimt: bool) -> *mut c_void;
            fn $free(dut: *mut c_void);
            fn $cycle(
                dut: *mut c_void,
                inputs: *const SystemInputs,
                harts_in: *const HartInputs,
                outputs: *mut SystemOutputs,
                harts_out: *mut HartOutputs,
            );
            fn $csr(dut: *mut c_void, hart: u32, index: u32, value: *mut u64) -> u32;
            fn $caches(
                dut: *mut c_void,
                index: u32,
                states: *mut u8,
                tags: *mut u32,
                data: *mut u64,
            );
            fn $l2(dut: *mut c_void, addr: u64, data: *mut u64) -> u32;
            #[cfg(feature = "probe")]
            fn $probe(dut: *mut c_void, hart: u32) -> *const Probe;
            #[cfg(feature = "probe")]
            fn $lines(dut: *mut c_void, count: *mut usize) -> *const LineEvent;
            #[cfg(feature = "probe")]
            fn $contents(
                dut: *mut c_void,
                shared: *mut *const SharedContents,
            ) -> *const HartContents;
            #[cfg(feature = "probe")]
            fn $save(dut: *mut c_void, size: *mut usize) -> *const u8;
            #[cfg(feature = "probe")]
            fn $restore(dut: *mut c_void, saved: *const u8, size: usize);
        }
        Functions {
            new: $new,
            free: $free,
            cycle: $cycle,
            csr: $csr,
            caches: $caches,
            l2: $l2,
            #[cfg(feature = "probe")]
            probe: $probe,
            #[cfg(feature = "probe")]
            lines: $lines,
            #[cfg(feature = "probe")]
            contents: $contents,
            #[cfg(feature = "probe")]
            save: $save,
            #[cfg(feature = "probe")]
            restore: $restore,
        }
    }};
}

/// One way of a data cache, at some doubleword.
#[derive(Clone, Copy, Debug)]
pub struct CacheWord {
    pub hart: usize,
    /// 0 to 3: invalid, shared, exclusive, modified.
    pub state: u8,
    pub addr: u64,
    pub data: u64,
}

pub struct Model {
    dut: *mut c_void,
    functions: Functions,
    pub inputs: SystemInputs,
    pub harts_in: Vec<HartInputs>,
    pub outputs: SystemOutputs,
    pub harts_out: Vec<HartOutputs>,
}

/// Everything that a model holds.
#[cfg(feature = "probe")]
pub struct SavedModel {
    dut: Box<[u8]>,
    inputs: SystemInputs,
    harts_in: Vec<HartInputs>,
    outputs: SystemOutputs,
    harts_out: Vec<HartOutputs>,
}

impl Model {
    /// `build.rs` builds models of one, two and three harts.
    pub fn new(harts: usize, mode: Mode, vcd: Option<&Path>, reset_pc: u64, zimt: bool) -> Self {
        let functions = match harts {
            1 => functions!(
                dut1_new, dut1_free, dut1_cycle, dut1_csr, dut1_caches, dut1_l2, dut1_probe,
                dut1_lines, dut1_contents, dut1_save, dut1_restore
            ),
            2 => functions!(
                dut2_new, dut2_free, dut2_cycle, dut2_csr, dut2_caches, dut2_l2, dut2_probe,
                dut2_lines, dut2_contents, dut2_save, dut2_restore
            ),
            3 => functions!(
                dut3_new, dut3_free, dut3_cycle, dut3_csr, dut3_caches, dut3_l2, dut3_probe,
                dut3_lines, dut3_contents, dut3_save, dut3_restore
            ),
            _ => panic!("no model of {harts} harts"),
        };
        let vcd = vcd.map(|p| CString::new(p.to_string_lossy().as_bytes()).unwrap());
        let path = vcd.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        Self {
            // SAFETY: `path` is null or a C string that outlives the call.
            dut: unsafe { (functions.new)(path, reset_pc, mode as u32, zimt) },
            functions,
            inputs: SystemInputs::default(),
            harts_in: vec![HartInputs::default(); harts],
            outputs: SystemOutputs::default(),
            harts_out: vec![HartOutputs::default(); harts],
        }
    }

    pub fn cycle(&mut self) {
        // SAFETY: `dut` is live until `drop`, the structs match dut.cpp's, and there
        // are as many as this model has harts.
        unsafe {
            (self.functions.cycle)(
                self.dut,
                &self.inputs,
                self.harts_in.as_ptr(),
                &mut self.outputs,
                self.harts_out.as_mut_ptr(),
            )
        }
    }

    /// Those that software alone changes, or what retires.
    pub fn csrs(&mut self, hart: usize) -> Vec<(u16, u64)> {
        self.csrs_from(hart, 0)
    }

    /// The counters of cycles and events, and what they can change: the events and `mip`.
    pub fn counters(&mut self, hart: usize) -> Vec<(u16, u64)> {
        self.csrs_from(hart, 32)
    }

    /// One of the lists in tb_top.sv.
    fn csrs_from(&mut self, hart: usize, first: u32) -> Vec<(u16, u64)> {
        let mut csrs = Vec::new();
        for index in first.. {
            let mut value = 0;
            // SAFETY: as in `cycle`.
            match unsafe { (self.functions.csr)(self.dut, hart as u32, index, &mut value) } {
                0 => break,
                addr => csrs.push((addr as u16, value)),
            }
        }
        csrs
    }

    /// What the data caches hold at an address with these bits 11:3, valid or not.
    pub fn caches(&mut self, index: u64) -> Vec<CacheWord> {
        let count = self.harts_in.len() * WAYS;
        let (mut states, mut tags, mut data) = (vec![0; count], vec![0; count], vec![0; count]);
        // SAFETY: as in `cycle`, and dut.cpp writes `count` elements of each.
        unsafe {
            (self.functions.caches)(
                self.dut,
                index as u32,
                states.as_mut_ptr(),
                tags.as_mut_ptr(),
                data.as_mut_ptr(),
            )
        }
        (0..count)
            .map(|i| CacheWord {
                hart: i / WAYS,
                state: states[i],
                addr: 0x8000_0000 | (tags[i] as u64) << 12 | index << 3,
                data: data[i],
            })
            .collect()
    }

    /// The pipeline of a hart as it was in the last cycle.
    #[cfg(feature = "probe")]
    pub fn probe(&self, hart: usize) -> &Probe {
        assert!(hart < self.harts_out.len());
        // SAFETY: as in `cycle`; what this points to is part of `dut`, and changes only
        // in `cycle`, which borrows `self` for itself. The struct matches probe.h's.
        unsafe { &*(self.functions.probe)(self.dut, hart as u32) }
    }

    /// What happened to lines in the last cycle.
    #[cfg(feature = "probe")]
    pub fn lines(&self) -> &[LineEvent] {
        let mut count = 0;
        // SAFETY: as in `probe`. It returns `count` structs, which match probe.h's, or
        // possibly null if there are none.
        unsafe {
            let events = (self.functions.lines)(self.dut, &mut count);
            match count {
                0 => &[],
                _ => std::slice::from_raw_parts(events, count),
            }
        }
    }

    /// What the caches and predictors hold after the last cycle.
    #[cfg(feature = "probe")]
    pub fn contents(&mut self) -> Contents {
        let mut shared = std::ptr::null();
        // SAFETY: as in `cycle`. Both point to parts of `dut`, the first to as many structs
        // as there are harts, and they are copied before anything else can change them.
        unsafe {
            let harts = (self.functions.contents)(self.dut, &mut shared);
            Contents {
                harts: std::slice::from_raw_parts(harts, self.harts_out.len()).to_vec(),
                shared: std::slice::from_raw_parts(shared, 1).to_vec(),
            }
        }
    }

    #[cfg(feature = "probe")]
    pub fn save(&mut self) -> SavedModel {
        let mut size = 0;
        // SAFETY: as in `cycle`. It returns `size` bytes, which are copied before the next
        // call, which may change them.
        let dut = unsafe {
            let saved = (self.functions.save)(self.dut, &mut size);
            std::slice::from_raw_parts(saved, size).into()
        };
        SavedModel {
            dut,
            inputs: self.inputs,
            harts_in: self.harts_in.clone(),
            outputs: self.outputs,
            harts_out: self.harts_out.clone(),
        }
    }

    /// Puts back what `save` returned, of this model.
    #[cfg(feature = "probe")]
    pub fn restore(&mut self, saved: &SavedModel) {
        assert_eq!(saved.harts_out.len(), self.harts_out.len());
        // SAFETY: as in `cycle`, and what it reads came from `save` of a model as large.
        unsafe { (self.functions.restore)(self.dut, saved.dut.as_ptr(), saved.dut.len()) }
        self.inputs = saved.inputs;
        self.harts_in.clone_from(&saved.harts_in);
        self.outputs = saved.outputs;
        self.harts_out.clone_from(&saved.harts_out);
    }

    /// The doubleword at an address in the shared cache, if that has it, and whether it
    /// is newer than memory.
    pub fn l2(&mut self, addr: u64) -> Option<(u64, bool)> {
        let mut data = 0;
        // SAFETY: as in `cycle`.
        match unsafe { (self.functions.l2)(self.dut, addr, &mut data) } {
            0 => None,
            state => Some((data, state == 2)),
        }
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: `dut` came from `new` and is not used again.
        unsafe { (self.functions.free)(self.dut) }
    }
}
