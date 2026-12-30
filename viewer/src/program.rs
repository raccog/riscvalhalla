//! What the viewer runs, and how it gets to where the viewer begins.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::{
    DRAM_BASE, LINUX_DEFAULT_CMDLINE, LinuxLoadConfig, SYSCON_BASE, TOHOST_PASS, load_linux,
    setup_linux_platform,
};
use riscvalhalla::{Access, Bus, Elf, SingleHart, Syscon, SysconAction};

use crate::sim::{Config, Ended, Sim};
use crate::source::Lines;
use crate::symbols::Symbols;

const DRAM_SIZE: u64 = 128 << 20;

/// Where a program is.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Elf(PathBuf),
    /// The images are no ELF files, so the names of the functions come from elsewhere:
    /// `vmlinux`, and OpenSBI's if they are of interest.
    Linux {
        opensbi: PathBuf,
        kernel: PathBuf,
        initrd: Option<PathBuf>,
        symbols: Vec<PathBuf>,
    },
}

enum Image {
    Elf(Box<Elf>),
    Linux {
        opensbi: Vec<u8>,
        kernel: Vec<u8>,
        initrd: Option<Vec<u8>>,
    },
}

pub struct Program {
    pub name: String,
    pub symbols: Symbols,
    pub(crate) lines: Vec<Lines>,
    pub tohost: Option<u64>,
    /// Linux's table of the functions that its system calls go to.
    pub system_calls: Option<u64>,
    /// The virtual addresses of Linux's image.
    pub linux: Option<Range<u64>>,
    pub(crate) kernel: Option<crate::os::Kernel>,
    image: Image,
}

impl Program {
    pub fn load(source: &Source) -> Result<Self, String> {
        let wrong = |path: &Path, error: String| format!("{}: {error}", path.display());
        let elf = |path: &PathBuf| Elf::load(path).map_err(|e| wrong(path, e.to_string()));
        let read = |path: &PathBuf| std::fs::read(path).map_err(|e| wrong(path, e.to_string()));
        let name = |path: &Path| path.file_name().unwrap_or_default().display().to_string();
        match source {
            Source::Elf(path) => {
                let elf = elf(path)?;
                let symbols = Symbols::of(&elf);
                Ok(Self {
                    name: name(path),
                    tohost: elf.section(".tohost").map(|s| s.header.addr),
                    system_calls: system_calls(&symbols),
                    lines: Lines::of(&elf, path).into_iter().collect(),
                    kernel: crate::os::Kernel::load(&elf, &symbols),
                    symbols,
                    linux: None,
                    image: Image::Elf(Box::new(elf)),
                })
            }
            Source::Linux {
                opensbi,
                kernel,
                initrd,
                symbols,
            } => {
                let elves: Vec<Elf> = symbols.iter().map(elf).collect::<Result<_, _>>()?;
                let lines = elves
                    .iter()
                    .zip(symbols)
                    .filter_map(|(elf, path)| Lines::of(elf, path))
                    .collect();
                let symbols = Symbols::of_all(&elves);
                Ok(Self {
                    name: format!("Linux ({})", name(kernel)),
                    lines,
                    tohost: None,
                    system_calls: system_calls(&symbols),
                    symbols,
                    linux: elves.iter().find_map(kernel_addresses),
                    kernel: None,
                    image: Image::Linux {
                        opensbi: read(opensbi)?,
                        kernel: read(kernel)?,
                        initrd: initrd.as_ref().map(read).transpose()?,
                    },
                })
            }
        }
    }

    /// Whether it wants something in its registers at the start, which the RTL cores' reset
    /// does not put there.
    pub fn needs_registers(&self) -> bool {
        matches!(self.image, Image::Linux { .. })
    }

    /// A hart at the start of the program.
    pub fn system(&self, harts: usize) -> Result<SingleHart, String> {
        match &self.image {
            Image::Elf(elf) => {
                let mut system = SingleHart::new();
                system.load_elf_into_ram(elf, DRAM_BASE, DRAM_SIZE)?;
                setup_linux_platform(&mut system, harts, None);
                Ok(system)
            }
            Image::Linux {
                opensbi,
                kernel,
                initrd,
            } => {
                let (system, _) = load_linux(LinuxLoadConfig {
                    opensbi,
                    kernel,
                    initrd: initrd.as_deref(),
                    dtb: None,
                    disk: None,
                    cmdline: LINUX_DEFAULT_CMDLINE,
                    dram_size: DRAM_SIZE,
                    isa: Some(IsaSubset::RTL),
                    harts,
                })?;
                Ok(system)
            }
        }
    }
}

/// Those of the kernel's sections, if it is one: it is in the upper half, and firmware is not.
fn kernel_addresses(elf: &Elf) -> Option<Range<u64>> {
    let sections = elf.sections.iter().map(|section| &section.header);
    let sections = sections.filter(|header| header.addr >> 63 != 0);
    let start = sections.clone().map(|header| header.addr).min()?;
    let end = sections.map(|header| header.addr + header.size).max()?;
    Some(start..end)
}

fn system_calls(symbols: &Symbols) -> Option<u64> {
    symbols.find_any("sys_call_table", |_| None).ok()
}

/// What the program has told the world since the last look: adds to the console, and returns
/// whether it has ended.
pub fn look_outside(bus: &mut Bus, tohost: Option<u64>, console: &mut String) -> Option<Ended> {
    if let Some(uart) = bus.uart_mut()
        && uart.has_tx()
    {
        let text = String::from_utf8_lossy(&uart.drain_tx()).replace('\r', "");
        console.push_str(&text);
    }
    let action = bus
        .device_mut::<Syscon>(SYSCON_BASE)
        .and_then(|syscon| syscon.take_action());
    let told = tohost.and_then(|addr| bus.read(addr, 8, Access::Load).ok());
    match (action, told) {
        (Some(SysconAction::Poweroff(0)), _) => Some(Ended::PoweredOff),
        (Some(SysconAction::Poweroff(code)), _) => Some(Ended::Failed(code as u64)),
        (Some(SysconAction::Reboot), _) => Some(Ended::Reset),
        (_, Some(TOHOST_PASS)) => Some(Ended::Passed),
        // An even value asks the host for something else than to stop.
        (_, Some(value)) if value & 1 != 0 => Some(Ended::Failed(value >> 1)),
        _ => None,
    }
}

/// Where the viewer begins, if not at the program's first instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A function or address, as it was typed: when a core first gets there.
    Code(String),
    /// When this has been written to the console.
    Text(String),
}

enum Until {
    Address(u64),
    Text(String),
    Steps(u64),
}

impl Until {
    fn new(program: &Program, place: &Place) -> Result<Self, String> {
        Ok(match place {
            Place::Code(text) => Self::Address(program.symbols.find(text)?),
            Place::Text(text) => Self::Text(text.clone()),
        })
    }
}

/// A program on its way to that place, in the simulator, which gets there hundreds of times
/// as fast as the RTL cores.
pub struct Skip {
    pub program: Rc<Program>,
    pub config: Config,
    pub console: String,
    /// Made by all harts.
    pub steps: u64,
    pub harts: Harts,
    until: Until,
    /// Harts that were at the address when this began, and are still. They have to come there
    /// again.
    still: Vec<usize>,
}

impl Skip {
    /// From the start of the program.
    pub fn new(program: Rc<Program>, config: &Config, place: &Place) -> Result<Self, String> {
        let until = Until::new(&program, place)?;
        Self::start(program, config, until)
    }

    /// From where a program is, which stays there to go on or to come back to.
    pub fn onward(sim: &mut Sim, place: &Place) -> Result<Self, String> {
        let until = Until::new(&sim.program, place)?;
        Self::go_on(sim, until)
    }

    /// Goes the same way again, for this many steps.
    pub fn again(program: Rc<Program>, config: &Config, steps: u64) -> Result<Self, String> {
        Self::start(program, config, Until::Steps(steps))?.arrived()
    }

    pub fn onward_again(sim: &mut Sim, steps: u64) -> Result<Self, String> {
        Self::go_on(sim, Until::Steps(steps))?.arrived()
    }

    fn arrived(mut self) -> Result<Self, String> {
        while !self.run(Duration::MAX)? {}
        Ok(self)
    }

    fn go_on(sim: &mut Sim, until: Until) -> Result<Self, String> {
        let harts = sim.hand_back()?;
        let is_there =
            |&id: &usize| matches!(until, Until::Address(addr) if harts.hart(id).pc == addr);
        Ok(Self {
            still: (0..harts.count()).filter(is_there).collect(),
            harts,
            program: sim.program.clone(),
            config: sim.config.clone(),
            console: sim.console.clone(),
            steps: 0,
            until,
        })
    }

    fn start(program: Rc<Program>, config: &Config, until: Until) -> Result<Self, String> {
        if config.zimt {
            return Err(
                "Memory tagging requires starting on the RTL cores. Skip is unavailable.".into(),
            );
        }
        let mut first = program.system(config.harts)?;
        if first.csrs.isa.is_none() {
            first.csrs.narrow(IsaSubset::RTL);
        }
        Ok(Self {
            harts: Harts::new(first, config.harts),
            program,
            config: config.clone(),
            console: String::new(),
            steps: 0,
            until,
            still: Vec::new(),
        })
    }

    /// Runs for a limited time, and says whether it is there.
    pub fn run(&mut self, budget: Duration) -> Result<bool, String> {
        const BETWEEN_LOOKS: u64 = 4096;
        let start = Instant::now();
        loop {
            let mut there = false;
            for _ in 0..BETWEEN_LOOKS {
                there = match self.until {
                    Until::Address(addr) => {
                        let hart = self.harts.current();
                        hart.pc == addr && !hart.is_waiting() && !self.still.contains(&hart.id)
                    }
                    Until::Steps(steps) => self.steps == steps,
                    Until::Text(_) => false,
                };
                if there {
                    break;
                }
                if !self.still.is_empty() {
                    let id = self.harts.current().id;
                    self.still.retain(|&still| still != id);
                }
                self.harts.step();
                self.steps += 1;
            }
            let old = self.console.len();
            let bus = &mut self.harts.bus;
            let ended = look_outside(bus, self.program.tohost, &mut self.console);
            if let Until::Text(text) = &self.until {
                let mut from = old.saturating_sub(text.len());
                while !self.console.is_char_boundary(from) {
                    from -= 1;
                }
                there = self.console[from..].contains(text);
            }
            if ended.is_some() {
                return Err(format!(
                    "The program ended before it got to {}.",
                    self.place()
                ));
            }
            if there {
                return Ok(true);
            }
            if start.elapsed() > budget {
                return Ok(false);
            }
        }
    }

    /// Where it goes, in words.
    pub fn place(&self) -> String {
        match &self.until {
            Until::Address(addr) => match self.program.symbols.at(*addr) {
                Some(name) => name,
                None => format!("{addr:x}"),
            },
            Until::Text(text) => format!("“{}”", text.trim()),
            Until::Steps(steps) => format!("step {steps}"),
        }
    }
}
