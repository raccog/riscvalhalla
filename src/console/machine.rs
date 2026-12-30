use super::*;

/// What runs the guest.
pub(super) enum Machine {
    Simulator {
        harts: Box<Harts>,
        lockstep: Option<Box<Lockstep>>,
        trace: bool,
        steps: u64,
    },
    #[cfg(feature = "rtl")]
    Rtl { core: Box<RtlCore>, trace: bool },
}

impl Machine {
    pub(super) fn new(hart: SingleHart, options: &Options) -> Result<Self, String> {
        if options.rtl {
            return Self::new_rtl(hart, options);
        }
        if options.lockstep.is_some() && options.harts > 1 {
            return Err("--lockstep of several harts needs --rtl".into());
        }
        Ok(Self::Simulator {
            lockstep: Lockstep::from_option(options.lockstep.as_deref(), &hart)?.map(Box::new),
            harts: Box::new(Harts::new(hart, options.harts)),
            trace: options.trace,
            steps: 0,
        })
    }

    #[cfg(not(feature = "rtl"))]
    fn new_rtl(_: SingleHart, _: &Options) -> Result<Self, String> {
        Err("built without the RTL core: add --features rtl".into())
    }

    #[cfg(feature = "rtl")]
    fn new_rtl(mut hart: SingleHart, options: &Options) -> Result<Self, String> {
        let spike = match options.lockstep.as_deref() {
            None | Some("self") => false,
            Some("spike") => true,
            Some(name) => return Err(format!("unknown reference {name:?}")),
        };
        add_boot_rom(&mut hart);
        let rtl_options = RtlOptions {
            spike,
            unchecked: options.lockstep.is_none(),
            no_caches: options.no_caches,
            latency: options.latency,
            harts: options.harts,
            zimt: options.zimt,
            ..RtlOptions::default()
        };
        Ok(Self::Rtl {
            core: Box::new(RtlCore::new(hart, &rtl_options)?),
            trace: options.trace,
        })
    }

    /// Memory and devices are shared by every core.
    pub(super) fn bus(&mut self) -> &mut crate::Bus {
        match self {
            Self::Simulator { harts, .. } => &mut harts.bus,
            #[cfg(feature = "rtl")]
            Self::Rtl { core, .. } => &mut core.machine.system.bus,
        }
    }

    pub(super) fn print_summary(&self) {
        #[cfg(feature = "rtl")]
        if let Self::Rtl { core, .. } = self {
            eprintln!(
                "{} steps in {} cycles, and {} asleep",
                core.retired,
                core.cycles() - core.asleep(),
                core.asleep()
            );
            for hart in 0..core.harts() {
                eprintln!("  core {hart}: {} steps", core.retired_by(hart));
            }
        }
    }

    /// Runs one step. Returns false if the machine has slept for a while
    /// instead.
    pub(super) fn step(&mut self) -> Result<bool, String> {
        match self {
            Self::Simulator {
                harts,
                lockstep,
                trace,
                steps,
            } => {
                *steps += 1;
                let before = trace.then(|| {
                    let (hart, bus) = harts.current_with_bus();
                    let raw = hart.fetch_instr(bus, hart.pc).unwrap_or(0);
                    (hart.id, hart.pc, raw, hart.regs.snapshot())
                });
                if let Some(lockstep) = lockstep {
                    let (hart, bus) = harts.current_with_bus();
                    let step = lockstep.step_on(hart, bus);
                    step.map_err(|d| d.to_string())?;
                } else {
                    harts.step();
                }
                if let Some((id, pc, raw, regs)) = before {
                    if harts.count() > 1 {
                        eprint!("hart {id} ");
                    }
                    print_trace_line(harts.hart(id), *steps, pc, raw, &regs);
                }
                Ok(!harts.all_waiting())
            }
            #[cfg(feature = "rtl")]
            Self::Rtl { core, trace } => {
                let commit = core.step()?;
                if let Some(commit) = commit.as_ref().filter(|_| *trace) {
                    eprintln!("{commit}");
                }
                Ok(commit.is_some())
            }
        }
    }
}
