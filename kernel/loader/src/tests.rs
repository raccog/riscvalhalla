use super::*;

const WITHIN: Range<usize> = 0x1_0000_0000..0x1_1000_0000;
const START: usize = WITHIN.start;

struct Header {
    kind: u32,
    flags: u32,
    offset: u64,
    address: u64,
    file_size: u64,
    size: u64,
}

const fn load(flags: u32, offset: u64, address: usize, file_size: u64, size: u64) -> Header {
    Header {
        kind: 1,
        flags,
        offset,
        address: address as u64,
        file_size,
        size,
    }
}

/// Code, constants and data as the linker makes them, and a header that is not to be loaded.
fn headers() -> Vec<Header> {
    let other = Header {
        kind: 0x6474_e551,
        ..load(6, 0, 0, 0, 0)
    };
    vec![
        load(5, 0x1000, START, 0x800, 0x800),
        load(4, 0x1800, START + 0x1000, 0x10, 0x10),
        other,
        load(6, 0x1900, START + 0x2000, 0x20, 0x3000),
    ]
}

fn file(headers: &[Header], entry: usize) -> Vec<u8> {
    let mut file = b"\x7fELF\x02\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend([2, 0, 243, 0, 1, 0, 0, 0]);
    file.extend((entry as u64).to_le_bytes());
    file.extend(64_u64.to_le_bytes());
    file.extend([0; 12]);
    for number in [64, 56, headers.len() as u16, 0, 0, 0] {
        file.extend(number.to_le_bytes());
    }
    assert_eq!(file.len(), 64);
    for header in headers {
        file.extend(header.kind.to_le_bytes());
        file.extend(header.flags.to_le_bytes());
        for number in [header.offset, header.address, header.address] {
            file.extend(number.to_le_bytes());
        }
        for number in [header.file_size, header.size, 0x1000] {
            file.extend(number.to_le_bytes());
        }
    }
    let used = file.len();
    file.extend((used..0x2000).map(|at| at as u8));
    file
}

fn refused(change: impl Fn(&mut Vec<Header>)) -> Option<Refused> {
    let mut headers = headers();
    change(&mut headers);
    Program::check(&file(&headers, START), WITHIN).err()
}

#[test]
fn finds_the_parts() {
    let file = file(&headers(), START + 6);
    let program = Program::check(&file, WITHIN).unwrap();
    assert_eq!(program.entry, START + 6);
    let part = |address, pages, data: Range<usize>, access| Part {
        address,
        pages,
        data: &file[data],
        access,
    };
    let expected = [
        part(START, 1, 0x1000..0x1800, Access::Code),
        part(START + 0x1000, 1, 0x1800..0x1810, Access::Constants),
        part(START + 0x2000, 3, 0x1900..0x1920, Access::Data),
    ];
    assert!(program.parts().eq(expected));
}

#[test]
fn refuses_what_cannot_be() {
    use Refused::*;
    let end = WITHIN.end;
    assert_eq!(refused(|_| {}), None);
    assert_eq!(refused(|all| all[0].flags = 7), Some(WritableCode));
    assert_eq!(refused(|all| all[3].flags = 7), Some(WritableCode));
    assert_eq!(refused(|all| all[3].flags = 2), Some(Damaged));
    // Only data can have tags.
    let tagged = abi::TAGGED_SEGMENT as u32;
    assert_eq!(refused(|all| all[3].flags |= tagged), None);
    assert_eq!(refused(|all| all[0].flags |= tagged), Some(Damaged));
    // Outside of the file, also by more than there are numbers for.
    assert_eq!(refused(|all| all[3].offset = 0x1ff0), Some(Damaged));
    assert_eq!(refused(|all| all[3].offset = u64::MAX - 5), Some(Damaged));
    assert_eq!(refused(|all| all[3].file_size = 0x3001), Some(Damaged));
    // Outside of the addresses, or over one another.
    assert_eq!(refused(|all| all[3].address += 1), Some(Place));
    assert_eq!(refused(|all| all[3].size = u64::MAX), Some(Place));
    assert_eq!(refused(|all| all[0].address -= 0x1000), Some(Place));
    assert_eq!(refused(|all| all[3].address -= 0x1000), Some(Place));
    let last = |all: &mut Vec<Header>| all[3].address = end as u64 - 0x3000;
    assert_eq!(refused(last), None);
    assert_eq!(
        refused(|all| all[3].address = end as u64 - 0x2000),
        Some(Place)
    );
    // It has to start in its code, and in what the file has of that.
    for entry in [0, START - 2, START + 1, START + 0x800, START + 0x1000] {
        let file = file(&headers(), entry);
        assert_eq!(Program::check(&file, WITHIN).err(), Some(Damaged));
    }
    assert_eq!(refused(Vec::clear), Some(Damaged));
}

#[test]
fn refuses_what_is_no_program() {
    let good = file(&headers(), START);
    for (at, byte) in [(0, 0), (4, 1), (5, 2), (16, 3), (18, 62)] {
        let mut file = good.clone();
        file[at] = byte;
        assert_eq!(
            Program::check(&file, WITHIN).err(),
            Some(Refused::NoProgram)
        );
    }
    for length in 0..64 {
        assert!(Program::check(&good[..length], WITHIN).is_err());
    }
}

/// Whatever is accepted is within the addresses and in order, and never more than the file has.
#[test]
fn survives_damage() {
    let good = file(&headers(), START);
    let mut state = 1_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 8) as usize % below
    };
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..300_000 {
        let mut file = good.clone();
        for _ in 0..1 + random(3) {
            // Whole bytes, single bits, and what is at the limits.
            let at = random(64 + 4 * 56);
            file[at] = match random(4) {
                0 => random(256) as u8,
                1 => file[at] ^ 1 << random(8),
                2 => 0xff,
                _ => 0,
            };
        }
        file.truncate(if random(8) == 0 {
            random(0x2000)
        } else {
            0x2000
        });
        let Ok(program) = Program::check(&file, WITHIN) else {
            refused += 1;
            continue;
        };
        accepted += 1;
        let mut free = WITHIN.start;
        for part in program.parts() {
            assert!(part.address >= free && part.address.is_multiple_of(PAGE));
            assert!(part.pages > 0 && part.data.len() <= part.pages * PAGE);
            free = part.end();
        }
        assert!(free <= WITHIN.end);
        let entry = |part: Part| {
            let code = part.address..part.address + part.data.len();
            part.access == Access::Code && code.contains(&program.entry)
        };
        assert!(program.parts().any(entry));
    }
    assert!(
        accepted > 10_000 && refused > 10_000,
        "{accepted}, {refused}"
    );
}

/// Whatever is in the note, or where it says that it is.
#[test]
fn has_a_version() {
    let note = |version: &[u8]| {
        let mut note = [8_u32, 16, 1].map(u32::to_le_bytes).concat();
        note.extend(b"program\0");
        note.extend(version);
        note.resize(36, 0);
        note
    };
    let with = |note: &[u8], offset: u64, size: u64| {
        let mut headers = headers();
        headers[2] = Header {
            kind: 4,
            ..load(4, offset, 0, size, size)
        };
        let mut file = file(&headers, START);
        file.extend(note);
        let program = Program::check(&file, WITHIN).unwrap();
        program.version().map(str::to_owned)
    };
    let good = note(b"1.20.3");
    assert_eq!(with(&good, 0x2000, 36).as_deref(), Some("1.20.3"));
    let long = b"123456.789.12345";
    assert_eq!(with(&note(long), 0x2000, 36).unwrap().as_bytes(), long);
    for bad in [&b""[..], b"1 2", b"1\x1b[2J", b"\xff"] {
        assert_eq!(with(&note(bad), 0x2000, 36), None);
    }
    for (offset, size) in [
        (0x2001, 36),
        (0x1fff, 36),
        (u64::MAX, 36),
        (0x2000, 35),
        (0x2000, 0),
    ] {
        assert_eq!(with(&good, offset, size), None);
    }
    for at in 0..20 {
        let mut other = good.clone();
        other[at] ^= 1;
        assert_eq!(with(&other, 0x2000, 36), None, "{at}");
    }
    let file = file(&headers(), START);
    assert_eq!(Program::check(&file, WITHIN).unwrap().version(), None);
}
