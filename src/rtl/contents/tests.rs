use super::*;

#[test]
fn branches_are_near_their_targets() {
    let near = |addr, target| {
        let branch = Branch {
            target,
            addr,
            ..Branch::default()
        };
        branch.likely_addr()
    };
    assert_eq!(near(0x1234, 0x8000_1000), 0x8000_1234);
    assert_eq!(near(0x3f_fff0, 0x8040_0010), 0x803f_fff0);
    assert_eq!(near(0x10, 0x803f_fff0), 0x8040_0010);
}
