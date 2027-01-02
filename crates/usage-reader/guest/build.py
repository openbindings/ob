#!/usr/bin/env python3
"""Build the module and write it to ../src/guest.wasm. With --check, only compare them.

Needs the toolchain that rust-toolchain.toml pins, with its wasm32-unknown-unknown target.
Panic messages name source files, so the flags below cut this machine's folders from them.
"""
import os
from pathlib import Path
import subprocess
import sys

GUEST = Path(__file__).resolve().parent
MODULE = GUEST.parent / 'src/guest.wasm'
TARGET = 'wasm32-unknown-unknown'

cargo_home = Path(os.environ.get('CARGO_HOME') or Path.home() / '.cargo').resolve()
target = Path(os.environ.get('CARGO_TARGET_DIR') or GUEST.parents[2] / 'target/usage-guest').resolve()
sysroot = subprocess.run(['rustc', '--print', 'sysroot'], cwd=GUEST, check=True, capture_output=True, text=True).stdout.strip()
flags = [f'--remap-path-prefix={path}={name}' for path, name in
         [(sysroot, '/rust'), (cargo_home, '/cargo'), (GUEST.parent, '/usage-reader')]]
subprocess.run(['cargo', 'build', '--locked', '--release', '--target', TARGET], cwd=GUEST, check=True, env={
    **os.environ, 'CARGO_TARGET_DIR': str(target), 'CARGO_ENCODED_RUSTFLAGS': '\x1f'.join(flags)})
built = (target / TARGET / 'release/usage_plan_guest.wasm').read_bytes()
if sys.argv[1:] == ['--check']:
    if built != MODULE.read_bytes():
        sys.exit(f'{MODULE} is not what this source builds')
else:
    MODULE.write_bytes(built)
print(f'{len(built)} bytes')
