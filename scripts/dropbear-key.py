#!/usr/bin/env python3
"""Writes an Ed25519 key without a passphrase, from ssh-keygen, as Dropbear wants it."""
import base64
import struct
import sys


def strings(data, count):
    for _ in range(count):
        size, = struct.unpack_from(">I", data)
        yield data[4:4 + size]
        data = data[4 + size:]


lines = open(sys.argv[1]).read().split("\n")
blob = base64.b64decode("".join(line for line in lines if not line.startswith("-----")))
assert blob.startswith(b"openssh-key-v1\0")
cipher, kdf, options = strings(blob[15:], 3)
assert cipher == b"none", "the key has a passphrase"
at = 15 + 12 + len(cipher + kdf + options) + 4  # and the number of keys
_, private = strings(blob[at:], 2)
kind, _, key = strings(private[8:], 3)  # after two check words
assert kind == b"ssh-ed25519" and len(key) == 64
sys.stdout.buffer.write(struct.pack(">I", len(kind)) + kind + struct.pack(">I", 64) + key)
