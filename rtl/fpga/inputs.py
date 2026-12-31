#!/usr/bin/env python3
"""Records a SHA-256 digest of the FPGA build inputs, updating the file only when it changes.

    rtl/fpga/inputs.py STAMP KEY [FILE...]

Make uses the stamp's mtime to decide whether the bitstream must be rebuilt, so a git checkout or
pull that touches RTL timestamps without changing any input bytes does not trigger Vivado.
"""
import hashlib
import os
import sys


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    stamp, key, *files = sys.argv[1:]
    digest = hashlib.sha256()
    digest.update(key.encode())
    digest.update(b"\0")
    for path in files:
        digest.update(path.encode())
        digest.update(b"\0")
        with open(path, "rb") as file:
            data = file.read()
        digest.update(str(len(data)).encode())
        digest.update(b"\0")
        digest.update(data)
    text = digest.hexdigest() + "\n"
    if os.path.exists(stamp):
        with open(stamp) as file:
            if file.read() == text:
                return
    with open(os.open(stamp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
        file.write(text)


if __name__ == "__main__":
    main()
