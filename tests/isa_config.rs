use riscvalhalla::{csr::MISA_VAL, isa::IsaSubset};

#[test]
fn dut_descriptions_match_misa() {
    for (config, misa) in [
        (
            include_str!("../config/riscvalhalla-rv64gc/riscvalhalla-rv64gc.yaml"),
            MISA_VAL,
        ),
        (
            include_str!("../config/riscvalhalla-rtl/riscvalhalla-rtl.yaml"),
            IsaSubset::RTL.misa(),
        ),
    ] {
        let extensions = config.split_once("implemented_extensions:").unwrap().1;
        let letters = extensions
            .lines()
            .take_while(|line| line.trim().is_empty() || line.starts_with([' ', '#']))
            .filter_map(|line| line.trim().strip_prefix("- { name: "))
            .filter_map(|line| line.split_once(','))
            .filter(|(name, _)| name.len() == 1)
            .fold(0u64, |bits, (name, _)| {
                bits | 1 << (name.as_bytes()[0] - b'A')
            });
        assert_eq!(letters, misa & ((1 << 26) - 1));
    }
}
