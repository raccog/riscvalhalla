//! Prints the prime numbers, up to its argument if it has one, and else until it is stopped.

#![no_std]
#![no_main]

use core::fmt::Write;

use program::Lines;
use program::started::{end, line};

program::version!("0.1.0");

#[unsafe(no_mangle)]
extern "C" fn _start(argument: usize) -> ! {
    // SAFETY: that is what the shell has put there.
    let line = unsafe { line(argument) }.trim_ascii();
    let mut lines = Lines::default();
    let last = match core::str::from_utf8(line).map(str::parse::<u64>) {
        _ if line.is_empty() => u64::MAX,
        Ok(Ok(last)) => last,
        _ => {
            let _ = writeln!(lines, "primes takes a number, up to which it counts");
            end(1)
        }
    };
    for number in 2..=last {
        let mut divisors = (2..).take_while(|divisor| divisor * divisor <= number);
        if divisors.all(|divisor| !number.is_multiple_of(divisor)) {
            let _ = writeln!(lines, "{number}");
        }
    }
    end(0)
}
