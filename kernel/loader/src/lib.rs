//! What has to be where before a program can start, by its ELF file. The file may be anything: what
//! `Program::check` accepts can be loaded as `parts` says without a look at it again.

#![cfg_attr(not(test), no_std)]

use core::ops::Range;

use abi::note;

pub const PAGE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// It is no ELF file of a program for this processor.
    NoProgram,
    /// It says something of itself that cannot be.
    Damaged,
    /// What it could write could also run.
    WritableCode,
    /// It is to be where it cannot, or in the place of something else.
    Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Code,
    Constants,
    Data,
    /// The same, and its tags are checked.
    Tagged,
}

/// Pages that belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part<'a> {
    /// A multiple of `PAGE`.
    pub address: usize,
    pub pages: usize,
    /// What is at the start of them. The rest is zeroes.
    pub data: &'a [u8],
    pub access: Access,
}

impl Part<'_> {
    pub fn end(&self) -> usize {
        self.address + self.pages * PAGE
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Program<'a> {
    file: &'a [u8],
    headers: usize,
    count: usize,
    /// The address of the first instruction.
    pub entry: usize,
}

const FILE_HEADER: usize = 64;
const PART_HEADER: usize = 56;

impl<'a> Program<'a> {
    /// All of it has to be within these addresses.
    pub fn check(file: &'a [u8], within: Range<usize>) -> Result<Self, Refused> {
        const EXECUTABLE: usize = 2;
        const RISCV: usize = 243;
        // For 64 bits, and the lowest byte first.
        if !file.starts_with(b"\x7fELF\x02\x01")
            || number(file, 16, 2) != Ok(EXECUTABLE)
            || number(file, 18, 2) != Ok(RISCV)
        {
            return Err(Refused::NoProgram);
        }
        let program = Self {
            file,
            headers: number(file, 32, 8)?,
            count: number(file, 56, 2)?,
            entry: number(file, 24, 8)?,
        };
        if program.headers < FILE_HEADER || number(file, 54, 2)? != PART_HEADER {
            return Err(Refused::Damaged);
        }
        // Each is behind the one before, as linkers have them.
        let mut free = within.start;
        let mut has_entry = false;
        for i in 0..program.count {
            let Some(part) = program.part(i, within.end)? else {
                continue;
            };
            if part.address < free {
                return Err(Refused::Place);
            }
            free = part.end();
            let code = part.address..part.address + part.data.len();
            has_entry |= part.access == Access::Code && code.contains(&program.entry);
        }
        if !has_entry || !program.entry.is_multiple_of(2) {
            return Err(Refused::Damaged);
        }
        Ok(program)
    }

    /// In the order of their addresses, with nothing twice.
    pub fn parts(&self) -> impl Iterator<Item = Part<'a>> {
        // `check` has seen that there are no errors.
        (0..self.count).filter_map(|i| self.part(i, usize::MAX).ok().flatten())
    }

    /// What it says of itself, if that is a word of visible characters.
    pub fn version(&self) -> Option<&'a str> {
        const NOTE: usize = 4;
        const VERSION_AT: usize = 20;
        let version = |i: usize| {
            // `check` has seen that the headers are there.
            let header = self.headers + i * PART_HEADER;
            let field = |at, size| number(self.file, header + at, size).ok();
            if field(0, 4)? != NOTE || field(32, 8)? != VERSION_AT + note::LONGEST_VERSION {
                return None;
            }
            let start = field(8, 8)?;
            let file = self.file.get(start..)?;
            let bytes = file.get(..VERSION_AT + note::LONGEST_VERSION)?;
            let sizes = [
                note::NAME.len(),
                note::LONGEST_VERSION,
                note::VERSION as usize,
            ];
            let is_it =
                (sizes.iter().enumerate()).all(|(i, &size)| number(bytes, 4 * i, 4) == Ok(size));
            if !is_it || bytes[12..VERSION_AT] != *note::NAME {
                return None;
            }
            let version = bytes[VERSION_AT..].split(|&byte| byte == 0).next()?;
            let is_word = !version.is_empty() && version.iter().all(u8::is_ascii_graphic);
            is_word.then(|| core::str::from_utf8(version).ok())?
        };
        (0..self.count).find_map(version)
    }

    /// None if that is nothing to load.
    fn part(&self, i: usize, end: usize) -> Result<Option<Part<'a>>, Refused> {
        const LOAD: usize = 1;
        let header = i
            .checked_mul(PART_HEADER)
            .and_then(|at| at.checked_add(self.headers))
            .ok_or(Refused::Damaged)?;
        let field = |at: usize, size| {
            let at = header.checked_add(at).ok_or(Refused::Damaged)?;
            number(self.file, at, size)
        };
        let [kind, flags] = [field(0, 4)?, field(4, 4)?];
        let [offset, address] = [field(8, 8)?, field(16, 8)?];
        let [file_size, size] = [field(32, 8)?, field(40, 8)?];
        if kind != LOAD || size == 0 {
            return Ok(None);
        }
        let tagged = flags & abi::TAGGED_SEGMENT != 0;
        let access = match flags & 0b111 {
            0b110 if tagged => Access::Tagged,
            0b100..=0b101 if tagged => return Err(Refused::Damaged),
            0b101 => Access::Code,
            0b100 => Access::Constants,
            0b110 => Access::Data,
            0b111 | 0b011 => return Err(Refused::WritableCode),
            _ => return Err(Refused::Damaged),
        };
        let file_end = offset.checked_add(file_size).ok_or(Refused::Damaged)?;
        let data = self.file.get(offset..file_end).ok_or(Refused::Damaged)?;
        if file_size > size {
            return Err(Refused::Damaged);
        }
        let last = address.checked_add(size).ok_or(Refused::Place)?;
        if !address.is_multiple_of(PAGE) || last > end {
            return Err(Refused::Place);
        }
        let part = Part {
            address,
            pages: size.div_ceil(PAGE),
            data,
            access,
        };
        Ok(Some(part))
    }
}

/// Of so many bytes, the lowest first.
fn number(file: &[u8], at: usize, size: usize) -> Result<usize, Refused> {
    let end = at.checked_add(size).ok_or(Refused::Damaged)?;
    let bytes = file.get(at..end).ok_or(Refused::Damaged)?;
    Ok((bytes.iter().rev()).fold(0, |value, &byte| value << 8 | usize::from(byte)))
}

#[cfg(test)]
mod tests;
