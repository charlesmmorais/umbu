"""Mede Umbu e SQLite na mesma carga. Uso: python comparar.py [linhas]"""

import os
import random
import sqlite3
import sys
import tempfile
import time

import umbu

N = int(sys.argv[1]) if len(sys.argv) > 1 else 50_000


def medir(nome, db, arquivo):
    r, t = {}, {}

    def marca(k, f):
        a = time.perf_counter()
        r[k] = f()
        t[k] = time.perf_counter() - a

    db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, grupo INTEGER, valor REAL, nome TEXT)")
    db.execute("CREATE INDEX ix ON t (grupo)")
    sorte = random.Random(1)
    linhas = [(sorte.randrange(1000), sorte.random() * 100, f"registro número {i}") for i in range(N)]
    db.commit()

    def carga():
        db.executemany("INSERT INTO t (grupo, valor, nome) VALUES (?, ?, ?)", linhas)
        db.commit()

    def um_a_um():
        for i in range(200):
            db.execute("UPDATE t SET valor = valor + 1 WHERE id = ?", (i + 1,))
            db.commit()

    marca(f"inserir {N} linhas em uma transação", carga)
    marca("200 commits, um por vez", um_a_um)
    marca("2000 buscas pela chave", lambda: [db.execute("SELECT nome FROM t WHERE id = ?", (i * 7 % N + 1,)).fetchone() for i in range(2000)])
    marca("500 buscas pelo índice", lambda: [db.execute("SELECT count(*), sum(valor) FROM t WHERE grupo = ?", (i,)).fetchone()[0] for i in range(500)])
    marca("somar a tabela inteira por grupo", lambda: len(db.execute("SELECT grupo, sum(valor) FROM t GROUP BY grupo").fetchall()))
    tam = os.path.getsize(arquivo) / 1e6
    db.execute("COMPACT" if nome == "Umbu" else "VACUUM")
    db.close()
    return r, t, (tam, os.path.getsize(arquivo) / 1e6)


with tempfile.TemporaryDirectory() as p:
    a, b = os.path.join(p, "a.db"), os.path.join(p, "b.umbu")
    s = sqlite3.connect(a)
    s.execute("PRAGMA synchronous = FULL")
    rs, ts, ms = medir("SQLite", s, a)
    ru, tu, mu = medir("Umbu", umbu.connect(b), b)
    assert rs == ru, "resultados diferentes"
    print(f"{'':42}{'SQLite':>10}{'Umbu':>10}")
    for k in ts:
        print(f"{k:42}{ts[k] * 1000:8.0f}ms{tu[k] * 1000:8.0f}ms")
    print(f"{'arquivo (no Umbu, com o histórico)':42}{ms[0]:8.1f}MB{mu[0]:8.1f}MB")
    print(f"{'arquivo compactado, sem histórico':42}{ms[1]:8.1f}MB{mu[1]:8.1f}MB")
