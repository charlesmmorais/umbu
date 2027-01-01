"""Monta o pacote para pip. Uso: python montar_wheel.py biblioteca plataforma destino

Exemplo: python montar_wheel.py umbu.dll win_amd64 saida
"""

import base64
import hashlib
import os
import sys
import zipfile

AQUI = os.path.dirname(os.path.abspath(__file__))
RAIZ = os.path.dirname(AQUI)


def ler(*p):
    with open(os.path.join(*p), "rb") as f:
        return f.read()


def montar(biblioteca, plataforma, destino):
    versao = next(l.split(b'"')[1].decode() for l in ler(RAIZ, "umbu", "Cargo.toml").splitlines() if l.startswith(b"version"))
    info = f"umbu-{versao}.dist-info"
    meta = (
        f"Metadata-Version: 2.1\nName: umbu\nVersion: {versao}\n"
        "Summary: Banco de dados embarcado com SQL, documentos e grafos, com uso igual ao do sqlite3\n"
        "License: MIT OR Apache-2.0\nProject-URL: Source, https://github.com/charlesmmorais/umbu\n"
        "Requires-Python: >=3.8\nDescription-Content-Type: text/markdown\n\n"
    )
    arquivos = {
        "umbu/__init__.py": ler(AQUI, "umbu.py"),
        "umbu/importar_sqlite.py": ler(AQUI, "importar_sqlite.py"),
        "umbu/" + os.path.basename(biblioteca): ler(biblioteca),
        f"{info}/METADATA": meta.encode() + ler(RAIZ, "docs", "guia.md"),
        f"{info}/WHEEL": f"Wheel-Version: 1.0\nGenerator: umbu\nRoot-Is-Purelib: false\nTag: py3-none-{plataforma}\n".encode(),
        f"{info}/LICENSE-MIT": ler(RAIZ, "LICENSE-MIT"),
        f"{info}/LICENSE-APACHE": ler(RAIZ, "LICENSE-APACHE"),
    }
    registro = "".join(
        f"{n},sha256={base64.urlsafe_b64encode(hashlib.sha256(b).digest()).rstrip(b'=').decode()},{len(b)}\n" for n, b in arquivos.items()
    )
    arquivos[f"{info}/RECORD"] = (registro + f"{info}/RECORD,,\n").encode()
    os.makedirs(destino, exist_ok=True)
    saida = os.path.join(destino, f"umbu-{versao}-py3-none-{plataforma}.whl")
    with zipfile.ZipFile(saida, "w", zipfile.ZIP_DEFLATED) as z:
        for n, b in arquivos.items():
            z.writestr(zipfile.ZipInfo(n, (2027, 1, 1, 0, 0, 0)), b, zipfile.ZIP_DEFLATED)
    return saida


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    print(montar(*sys.argv[1:]))
