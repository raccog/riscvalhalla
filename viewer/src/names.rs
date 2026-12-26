//! The names of variables by their physical addresses, which is where the caches have them.
//! Most programs run at physical addresses. Linux's symbols are virtual addresses, so this
//! finds out where it has put its image, and each core's own copies of some variables.

use std::ops::Range;

use riscvalhalla::platform::{DRAM_BASE, LINUX_KERNEL_OFFSET};

use crate::program::Program;
use crate::ram::through_table;
use crate::sim::Sim;
use crate::symbols::Symbols;

/// Where Linux's image is in physical memory.
const IMAGE: u64 = DRAM_BASE + LINUX_KERNEL_OFFSET;
/// `SYSTEM_FREEING_INITMEM`, from which on others may use the memory of what only the start
/// needed.
const FREES: u64 = 2;

pub struct Names<'a> {
    symbols: &'a Symbols,
    linux: Option<Linux>,
}

/// All but the copies are virtual addresses.
struct Linux {
    image: Range<u64>,
    freed: Range<u64>,
    /// The variables of which each core has a copy. What is here is only what the copies are
    /// made from.
    originals: Range<u64>,
    /// A core, and the physical address of its copies.
    copies: Vec<(usize, u64)>,
}

impl<'a> Names<'a> {
    pub fn of(sim: &'a Sim) -> Self {
        let Program { symbols, linux, .. } = &*sim.program;
        Self {
            symbols,
            linux: linux.clone().map(|image| Linux::of(sim, image)),
        }
    }

    /// `name+0x10`, for the variable or function at a physical address.
    pub fn at(&self, pa: u64) -> Option<String> {
        let Some(linux) = &self.linux else {
            return self.symbols.at_any(pa);
        };
        let size = linux.originals.end - linux.originals.start;
        for &(hart, start) in &linux.copies {
            if (start..start + size).contains(&pa) {
                let name = self.symbols.at_any(linux.originals.start + (pa - start))?;
                return Some(format!("core {hart}'s {name}"));
            }
        }
        let va = linux.image.start.checked_add(pa.checked_sub(IMAGE)?)?;
        let is_there = linux.image.contains(&va) && !linux.freed.contains(&va);
        is_there.then(|| self.symbols.at_any(va)).flatten()
    }

    /// Where a virtual address of the kernel is, whatever the page table and mode are. Of a
    /// variable that each core has, this is the copy of `hart`.
    pub fn physical(&self, hart: usize, va: u64) -> Option<u64> {
        let linux = self.linux.as_ref()?;
        if linux.originals.contains(&va)
            && let Some((_, start)) = linux.copies.iter().find(|(of, _)| *of == hart)
        {
            return Some(start + (va - linux.originals.start));
        }
        linux.physical(va)
    }
}

impl Linux {
    fn of(sim: &Sim, image: Range<u64>) -> Self {
        let mut linux = Self {
            image,
            freed: 0..0,
            originals: 0..0,
            copies: Vec::new(),
        };
        let find = |name: &str| sim.program.symbols.find_any(name, |_| None).ok();
        let between = |from, to| Some(find(from)?..find(to)?);
        let read = |va: u64, size: usize| {
            let mut bytes = [0; 8];
            let is_there = sim.read_ram(linux.physical(va)?, &mut bytes[..size]);
            is_there.then_some(u64::from_le_bytes(bytes))
        };
        let state = find("system_state").and_then(|va| read(va, 4));
        let freed = between("__init_begin", "__init_end").filter(|_| state >= Some(FREES));
        let originals = between("__per_cpu_start", "__per_cpu_end").unwrap_or(0..0);
        // Linux numbers the cores by the order in which they came.
        let copy = |cpu: u64| {
            let hart = read(find("__cpuid_to_hartid_map")? + cpu * 8, 8)? as usize;
            let offset = read(find("__per_cpu_offset")? + cpu * 8, 8).filter(|o| *o != 0)?;
            let start = through_table(sim, originals.start.wrapping_add(offset))?;
            (hart < sim.config.harts).then_some((hart, start))
        };
        let copies = (0..sim.config.harts as u64).filter_map(copy).collect();
        linux.freed = freed.unwrap_or(0..0);
        linux.originals = originals;
        linux.copies = copies;
        linux
    }

    fn physical(&self, va: u64) -> Option<u64> {
        (self.image.contains(&va)).then(|| IMAGE + (va - self.image.start))
    }
}
