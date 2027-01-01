#!/bin/sh
# Mede o espaço de programa de cada motor em RISC-V (ESP32-C3), em bytes.
set -e
cd "$(dirname "$0")"
ALVO=riscv32imc-unknown-none-elf
for f in "" ekv seq; do
  cargo build -q --release --target $ALVO --features "$f"
  B=target/$ALVO/release/tamanho
  ram=$(python3 - "$B" <<'P'
import struct, subprocess, sys
b = open(sys.argv[1], 'rb').read()
for l in subprocess.run(['nm', sys.argv[1]], capture_output=True, text=True).stdout.splitlines():
    if l.endswith('RAM_DO_BANCO'):
        end = int(l.split()[0], 16)
        n, t = struct.unpack_from('<H', b, 44)[0], struct.unpack_from('<I', b, 28)[0]
        for i in range(n):
            _, off, va, _, tam, *_ = struct.unpack_from('<8I', b, t + 32 * i)
            if va <= end < va + tam:
                print(struct.unpack_from('<I', b, off + end - va)[0])
P
)
  printf '%-12s programa: %s bytes; RAM do banco: %s bytes\n' "${f:-vazio}" \
    "$(size "$B" | awk 'NR==2{print $1+$2}')" "${ram:--}"
done
