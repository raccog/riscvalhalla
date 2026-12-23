//! Finds the built ISA test ELFs.
//!
//! `build.rs` uses this to generate one `#[test]` per ELF, and the test
//! binaries use it to check that the generated list still matches the disk.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub const RISCV_TESTS_DIR: &str = "riscv-tests/isa";
pub const ARCH_TESTS_DIR: &str = "riscv-arch-test/work/riscvalhalla-rv64gc/elfs";
/// From `make riscv-arch-test ISA=rv64imac`.
pub const ARCH_RV64IMAC_TESTS_DIR: &str = "riscv-arch-test/work/riscvalhalla-rv64imac/elfs";

/// Names of the entries in `dir` that are directories or, if `dirs` is false,
/// regular files. Empty if `dir` does not exist.
fn entry_names(dir: &Path, dirs: bool) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type()
                .is_ok_and(|t| if dirs { t.is_dir() } else { t.is_file() })
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

/// Sorted ELF names in `isa_dir`, such as `rv64ui-p-add`.
pub fn discover_riscv_tests(isa_dir: &Path) -> Vec<String> {
    let mut names = entry_names(isa_dir, false);
    names.retain(|name| {
        !name.contains('.')
            && (name.starts_with("rv64") || name.starts_with("hypervisor-"))
            && (name.contains("-p-") || name.contains("-v-"))
    });
    names.sort();
    names
}

/// Sorted ELF paths relative to `arch_dir`, such as `rv64i/I/I-add-00.elf`.
pub fn discover_arch_tests(arch_dir: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    for suite in ["rv64i", "priv"] {
        let suite_dir = arch_dir.join(suite);
        for group in entry_names(&suite_dir, true) {
            for file in entry_names(&suite_dir.join(&group), false) {
                if file.ends_with(".elf") {
                    paths.push(format!("{suite}/{group}/{file}"));
                }
            }
        }
    }
    paths.sort();
    paths
}

/// Panics if the ELFs on disk are not the ones tests were generated for.
///
/// Cargo decides whether to rerun `build.rs` from timestamps, so ELFs copied in
/// with old ones can go unnoticed, and their tests would silently not run.
pub fn assert_up_to_date(generated: &[&str], on_disk: &[String]) {
    let generated: BTreeSet<&str> = generated.iter().copied().collect();
    let on_disk: BTreeSet<&str> = on_disk.iter().map(String::as_str).collect();
    let added: Vec<_> = on_disk.difference(&generated).take(5).collect();
    let removed: Vec<_> = generated.difference(&on_disk).take(5).collect();
    assert!(
        added.is_empty() && removed.is_empty(),
        "tests were generated for {} ELFs but {} are on disk; \
         run `touch build.rs` and test again\n\
         without a test (first 5): {added:?}\n\
         no longer on disk (first 5): {removed:?}",
        generated.len(),
        on_disk.len(),
    );
}
