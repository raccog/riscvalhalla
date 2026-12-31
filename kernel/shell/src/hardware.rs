//! Shows what the kernel and device servers know of the hardware.

use core::fmt::{self, Write, from_fn};

use abi::{DEVICES, Error, Hardware, entropy, hardware, network, right, slot};
use program::files::Problem;
use program::{Lines, Server, call, map, unmap};

use crate::sent::ROOT;

const SECTOR_BYTES: usize = 512;
const BLOCK_BYTES: usize = 4096;

/// Prints CPU, memory, and device details from the kernel's hardware page and the servers.
pub fn show() -> fmt::Result {
    let info = match read_hardware() {
        Ok(info) => info,
        Err(error) => {
            return writeln!(Server, "the kernel's hardware page cannot be read: {error:?}");
        }
    };
    let mut lines = Lines::default();
    writeln!(lines, "isa       {}", isa(info.misa))?;
    writeln!(
        lines,
        "id        vendor {:#x}, arch {:#x}, imp {:#x}",
        info.mvendorid, info.marchid, info.mimpid
    )?;
    writeln!(lines, "cores     {}", info.cores)?;
    writeln!(
        lines,
        "paging    {}, {} pages",
        paging(info.satp_mode),
        size(info.page_size)
    )?;
    let tagging = match info.flags & hardware::MEMORY_TAGGING != 0 {
        true => "Zimt (4-bit)",
        false => "none",
    };
    writeln!(lines, "tagging   {tagging}")?;
    writeln!(lines, "timer     {}", frequency(info.time_hz))?;
    let free = info.free_pages.saturating_mul(info.page_size);
    let kernel = info.ram_size.saturating_sub(free);
    writeln!(
        lines,
        "memory    {} at {:#x} ({} kernel, {} free at boot)",
        size(info.ram_size),
        info.ram_base,
        size(kernel),
        size(free)
    )?;
    writeln!(lines, "uart      16550 at 0x10000000, IRQ 10")?;
    write_ethernet(&mut lines)?;
    write_entropy(&mut lines)?;
    write_card(&mut lines)?;
    let secret = match info.flags & hardware::BOARD_SECRET != 0 {
        true => "present",
        false => "none",
    };
    writeln!(lines, "secret    {secret}")
}

/// Maps the kernel's read-only hardware page long enough to copy its words out.
fn read_hardware() -> Result<Hardware, Error> {
    map(slot::HARDWARE, DEVICES.start, right::READ)?;
    // SAFETY: mapped read-only at `DEVICES.start`, and every field of `Hardware` is a word.
    let info = unsafe { (DEVICES.start as *const Hardware).read_volatile() };
    let _ = unmap(slot::HARDWARE);
    Ok(info)
}

fn write_ethernet(lines: &mut Lines) -> fmt::Result {
    match call(slot::NETWORK, [network::MAC, 0, 0, 0, 0]) {
        Ok([address, ..]) => {
            let [_, _, a, b, c, d, e, f] = (address as u64).to_be_bytes();
            writeln!(lines, "ethernet  {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
        }
        Err(Error::Gone) => writeln!(lines, "ethernet  none"),
        Err(error) => writeln!(lines, "ethernet  cannot be asked ({error:?})"),
    }
}

fn write_entropy(lines: &mut Lines) -> fmt::Result {
    match call(slot::RANDOM, [entropy::STATUS, 0, 0, 0, 0]) {
        Ok([1, good, total, fewest, _]) => {
            let note = if good < fewest { " (too few)" } else { "" };
            writeln!(lines, "entropy   {good} of {total} rings good{note}")
        }
        Ok(_) => writeln!(lines, "entropy   unknown"),
        Err(Error::Gone) => writeln!(lines, "entropy   none"),
        Err(error) => writeln!(lines, "entropy   cannot be asked ({error:?})"),
    }
}

fn write_card(lines: &mut Lines) -> fmt::Result {
    match ROOT.volume() {
        Ok(volume) => {
            let card = volume.card_sectors.saturating_mul(SECTOR_BYTES);
            let total = volume.total_blocks.saturating_mul(BLOCK_BYTES);
            let free = volume.free_blocks.saturating_mul(BLOCK_BYTES);
            writeln!(
                lines,
                "card      {} ({} volume, {} free)",
                size(card),
                size(total),
                size(free)
            )
        }
        Err(Problem::NoStorage) => writeln!(lines, "card      none"),
        Err(problem) => writeln!(lines, "card      {problem}"),
    }
}

/// Decodes `misa` into a canonical RISC-V ISA string and privilege modes.
fn isa(misa: usize) -> impl fmt::Display {
    from_fn(move |to| {
        let base = match misa >> (usize::BITS - 2) {
            1 => "RV32",
            2 => "RV64",
            3 => "RV128",
            _ => "RV?",
        };
        to.write_str(base)?;
        // Canonical single-letter order from the RISC-V Unprivileged Specification.
        const ORDER: &[u8] = b"IEMAFDQLCBJKPTVNH";
        let has = |letter: u8| misa & (1usize << (letter - b'A')) != 0;
        for &letter in ORDER {
            if has(letter) {
                to.write_char(letter as char)?;
            }
        }
        for letter in b'A'..=b'Z' {
            if !ORDER.contains(&letter) && !matches!(letter, b'S' | b'U') && has(letter) {
                to.write_char(letter as char)?;
            }
        }
        to.write_str(" (M")?;
        if has(b'S') {
            to.write_str(", S")?;
        }
        if has(b'U') {
            to.write_str(", U")?;
        }
        to.write_char(')')
    })
}

fn paging(mode: usize) -> impl fmt::Display {
    from_fn(move |to| match mode {
        0 => to.write_str("bare"),
        8 => to.write_str("Sv39"),
        9 => to.write_str("Sv48"),
        10 => to.write_str("Sv57"),
        mode => write!(to, "mode {mode}"),
    })
}

fn frequency(hz: usize) -> impl fmt::Display {
    from_fn(move |to| {
        if hz >= 1_000_000 && hz.is_multiple_of(1_000_000) {
            write!(to, "{} MHz", hz / 1_000_000)
        } else if hz >= 1_000_000 && hz.is_multiple_of(100_000) {
            write!(to, "{}.{} MHz", hz / 1_000_000, (hz / 100_000) % 10)
        } else if hz >= 1_000 && hz.is_multiple_of(1_000) {
            write!(to, "{} kHz", hz / 1_000)
        } else {
            write!(to, "{hz} Hz")
        }
    })
}

fn size(bytes: usize) -> impl fmt::Display {
    from_fn(move |to| {
        const KIB: usize = 1 << 10;
        const MIB: usize = 1 << 20;
        const GIB: usize = 1 << 30;
        let (unit, scale) = if bytes >= GIB {
            ("GiB", GIB)
        } else if bytes >= MIB {
            ("MiB", MIB)
        } else if bytes >= KIB {
            ("KiB", KIB)
        } else {
            return write!(to, "{bytes} B");
        };
        let whole = bytes / scale;
        let tenths = (bytes % scale) * 10 / scale;
        match tenths {
            0 => write!(to, "{whole} {unit}"),
            _ => write!(to, "{whole}.{tenths} {unit}"),
        }
    })
}
