#!/usr/bin/env python3
"""Writes the board's secret as $readmemh takes it, a doubleword to a line.

    rtl/fpga/secrethex.py SECRET.hex [FILE]

FILE has the secret, 32 random bytes, and must be outside the repository. Without it there is none,
which is all zeroes, unless SECRET.hex is there already: then that stays, so that `make fpga` does
not need to be told of the secret each time.
"""
import os
import sys

REPOSITORY = os.path.realpath(os.path.join(os.path.dirname(__file__), "../.."))
LENGTH = 32


def read(name):
    path = os.path.realpath(os.path.expanduser(name))
    if os.path.commonpath([path, REPOSITORY]) == REPOSITORY:
        sys.exit("SECRET_FILE: the file is in the repository, where it could be committed")
    try:
        with open(path, "rb") as file:
            secret = file.read(LENGTH + 1)
    except OSError as error:
        sys.exit(f"SECRET_FILE: {error}")
    # A text of 32 letters would be easier to guess than random bytes, as would anything like it.
    if len(secret) != LENGTH or len(set(secret)) < 16 or secret.isascii():
        sys.exit(f"SECRET_FILE: not {LENGTH} random bytes, as from `head -c {LENGTH} /dev/urandom`")
    return secret


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    target, name = sys.argv[1], "".join(sys.argv[2:])
    if not name and os.path.exists(target):
        return
    secret = read(name) if name else bytes(LENGTH)
    words = [secret[at:at + 8][::-1].hex() + "\n" for at in range(0, LENGTH, 8)]
    text = "".join(words)
    if os.path.exists(target):
        with open(target) as file:
            if file.read() == text:
                return  # or the whole design would be built again
    # Nobody else is to read it.
    with open(os.open(target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
        file.write(text)


if __name__ == "__main__":
    main()
