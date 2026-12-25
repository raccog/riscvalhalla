//! Access to CSRs by name: `csr::read!("scause")`.

macro_rules! read {
    ($csr:literal) => {{
        let value: usize;
        // SAFETY: no CSR that this kernel reads changes by that.
        unsafe { core::arch::asm!(concat!("csrr {}, ", $csr), out(reg) value) };
        value
    }};
}

/// Unsafe, as some CSRs decide what the code after it does.
macro_rules! write {
    ($csr:literal, $value:expr) => {
        core::arch::asm!(concat!("csrw ", $csr, ", {}"), in(reg) $value as usize)
    };
}

/// Sets the bits that are 1 in the value.
macro_rules! set {
    ($csr:literal, $bits:expr) => {
        core::arch::asm!(concat!("csrs ", $csr, ", {}"), in(reg) $bits as usize)
    };
}

/// Clears them.
macro_rules! clear {
    ($csr:literal, $bits:expr) => {
        core::arch::asm!(concat!("csrc ", $csr, ", {}"), in(reg) $bits as usize)
    };
}

pub(crate) use {clear, read, set, write};
