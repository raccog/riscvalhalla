use super::*;

#[test]
fn x0_remains_hardwired_zero() {
    let mut regs = Registers::default();
    regs.set(0, 0x1234);
    regs.set(1, 0x5678);
    assert_eq!(regs.get(0), 0);
    assert_eq!(regs.get(1), 0x5678);
}
