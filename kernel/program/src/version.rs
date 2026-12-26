//! The version of a program, in its ELF file. There `run` and `readelf -n` find it.

/// An ELF note.
#[repr(C)]
pub struct Note {
    name_size: u32,
    size: u32,
    kind: u32,
    name: [u8; 8],
    version: [u8; abi::note::LONGEST_VERSION],
}

impl Note {
    pub const fn new(version: &str) -> Self {
        let from = version.as_bytes();
        assert!(!from.is_empty() && from.len() <= abi::note::LONGEST_VERSION);
        let mut bytes = [0; abi::note::LONGEST_VERSION];
        let mut i = 0;
        while i < from.len() {
            bytes[i] = from[i];
            i += 1;
        }
        Self {
            name_size: abi::note::NAME.len() as u32,
            size: abi::note::LONGEST_VERSION as u32,
            kind: abi::note::VERSION,
            name: *abi::note::NAME,
            version: bytes,
        }
    }
}

/// Once in each program: its version, which is that of its package, or this one.
#[macro_export]
macro_rules! version {
    () => {
        $crate::version!(env!("CARGO_PKG_VERSION"));
    };
    ($version:expr) => {
        #[used]
        #[unsafe(link_section = ".note.version")]
        static VERSION: $crate::version::Note = $crate::version::Note::new($version);
    };
}
