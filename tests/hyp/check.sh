#!/bin/sh
# Runs riscv-hyp-tests through the command given (a simulate invocation) and
# checks the result: the run has to reach the suite's "end" and report PASS
# (the suite exits 0 whatever it found), and every check it prints as FAILED
# has to be named in tests/hyp/expected-failures. Runs of whitespace are
# squeezed on both sides, since the suite pads its names, and carriage
# returns dropped (the board's UART sends CRLF).
#
#   tests/hyp/check.sh ./obj_dir/simulate --ram 256 obj_dir/hyp/rvh_test.elf
# EXPECTED names another list (make board-tests: the RTL's).
expected=${EXPECTED:-"$(dirname "$0")/expected-failures"}
log=$(mktemp)
trap 'rm -f "$log"' EXIT

"$@" > "$log" 2>&1
status=$?

squeeze() { tr -d '\r' | sed 's/\x1b\[[0-9;]*m//g' | tr -s ' \t' '  ' | sed 's/^ //; s/ $//'; }

clean=$(squeeze < "$log")
allowed=$(grep -v '^#' "$expected" | grep -v '^[[:space:]]*$' | squeeze)
failed=$(printf '%s\n' "$clean" | grep -E '.+ FAILED$' | sed 's/ FAILED$//')

bad=0
if [ $status -ne 0 ] || ! printf '%s\n' "$clean" | grep -qx 'end'; then
    echo "riscv-hyp-tests did not run to its end (exit $status):"
    tail -30 "$log"
    bad=1
fi
unexpected=$(printf '%s\n' "$failed" | grep -v '^$' | grep -vxF "$allowed")
if [ -n "$unexpected" ]; then
    printf '%s\n' "$unexpected" | sed 's/^/riscv-hyp-tests: unexpected FAILED check: /'
    bad=1
fi

passed=$(printf '%s\n' "$clean" | grep -cE '.+ PASSED$')
nfailed=$(printf '%s\n' "$failed" | grep -c .)
if [ $bad -eq 0 ]; then
    echo "riscv-hyp-tests: $passed checks passed; the $nfailed that failed are all expected ($expected)"
else
    echo "riscv-hyp-tests: FAILED ($passed checks passed, $nfailed failed)"
fi
exit $bad
