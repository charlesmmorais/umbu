"""Testes do módulo Python, do importador e do programa. Roda em qualquer sistema.

Uso: python testes.py [caminho do programa umbu]
"""

import datetime
import os
import random
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

import importar_sqlite
import umbu

PROGRAMA = None


class Base(unittest.TestCase):
    def setUp(self):
        self.pasta = tempfile.TemporaryDirectory()
        self.arq = os.path.join(self.pasta.name, "ação teste.umbu")

    def tearDown(self):
        self.pasta.cleanup()


class Modulo(Base):
    def test_como_sqlite3(self):
        db = umbu.connect(self.arq)
        db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, nome TEXT, dados DOC, foto BLOB, dia DATE)")
        c = db.execute("INSERT INTO t (nome, dados, foto, dia) VALUES (?, ?, ?, ?)", ("João", {"a": [1, None]}, b"\x00\xff", datetime.date(2027, 1, 1)))
        self.assertEqual((c.lastrowid, c.rowcount), (1, 1))
        self.assertTrue(db.in_transaction)
        db.rollback()
        self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone(), (0,))
        db.executemany("INSERT INTO t (nome) VALUES (:n)", [{"n": "a"}, {"n": "b"}, {"n": "c"}])
        db.commit()
        db.row_factory = umbu.Row
        l = db.execute("SELECT nome, id FROM t WHERE id > ? ORDER BY id", (1,)).fetchall()
        self.assertEqual([(x["nome"], x[1]) for x in l], [("b", 2), ("c", 3)])
        self.assertEqual(dict(l[0]), {"nome": "b", "id": 2})
        with self.assertRaises(umbu.IntegrityError):
            db.execute("INSERT INTO t (id) VALUES (1)")
        with self.assertRaises(umbu.OperationalError):
            db.execute("SELECT * FROM nada")
        with self.assertRaises(umbu.OperationalError):
            umbu.connect(self.arq)
        db.close()
        with umbu.connect(self.arq) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone()[0], 3)
            db.execute("INSERT INTO t (nome, dados, foto) VALUES ('x', ?, ?)", ({"ç": "é"}, b"\x00\xff"))
        self.assertEqual(db.execute("SELECT dados, foto FROM t WHERE nome = 'x'").fetchone(), ({"ç": "é"}, b"\x00\xff"))
        db.close()
        with self.assertRaises(umbu.ProgrammingError):
            db.execute("SELECT 1")

    def test_varias_threads(self):
        db = umbu.connect(self.arq, autocommit=True)
        db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, x INT)")
        ts = [threading.Thread(target=lambda: [db.execute("INSERT INTO t (x) VALUES (1)") for _ in range(50)]) for _ in range(4)]
        [t.start() for t in ts]
        [t.join() for t in ts]
        self.assertEqual(db.execute("SELECT count(*), sum(x) FROM t").fetchone(), (200, 200))
        db.close()

    def test_programa_morto_no_meio(self):
        """Mata um processo que grava sem parar; tudo que ele confirmou tem de estar lá."""
        codigo = (
            "import umbu, sys\n"
            "db = umbu.connect(sys.argv[1], autocommit=True)\n"
            "db.execute('CREATE TABLE IF NOT EXISTS t (id INTEGER PRIMARY KEY, x TEXT)')\n"
            "db.execute('CREATE INDEX IF NOT EXISTS ix ON t (x)')\n"
            "while True:\n"
            "    print(db.execute('INSERT INTO t (x) VALUES (?)', ('y' * 300,)).lastrowid, flush=True)\n"
        )
        for _ in range(8):
            p = subprocess.Popen([sys.executable, "-c", codigo, self.arq], stdout=subprocess.PIPE, text=True, cwd=os.path.dirname(os.path.abspath(__file__)))
            p.stdout.readline()
            time.sleep(random.uniform(0.05, 0.4))
            p.kill()
            ditos = [int(x) for x in p.stdout.read().split("\n")[:-1] if x]
            p.wait()
            p.stdout.close()
            db = umbu.connect(self.arq)
            n = db.execute("SELECT max(id) FROM t").fetchone()[0]
            if ditos:
                self.assertGreaterEqual(n, ditos[-1])
                self.assertLessEqual(n, ditos[-1] + 1)
            self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone()[0], n)
            db.execute("CHECK")
            db.close()


class IgualAoSqlite(Base):
    """As mesmas consultas sorteadas, no SQLite e no Umbu."""

    def test_consultas(self):
        r = random.Random(5)
        s, u = sqlite3.connect(":memory:"), umbu.connect(":memory:")
        for db in (s, u):
            db.execute("CREATE TABLE a (id INTEGER PRIMARY KEY, n INTEGER, r REAL, t TEXT)")
            db.execute("CREATE TABLE b (id INTEGER PRIMARY KEY, a INTEGER, n INTEGER, t TEXT)")
            db.execute("CREATE INDEX an ON a (n, t)")
            db.execute("CREATE INDEX ba ON b (a)")
        for i in range(120):
            la = (i, r.choice([None, *range(-5, 6)]), r.choice([None, r.randint(-20, 20) / 4]), r.choice([None, "x", "y", "Zé", "abc", "ab"]))
            lb = (i, r.choice([None, *range(0, 130, 3)]), r.randint(-3, 3), r.choice(["x", "y", "w"]))
            for db in (s, u):
                db.execute("INSERT INTO a VALUES (?, ?, ?, ?)", la)
                db.execute("INSERT INTO b VALUES (?, ?, ?, ?)", lb)

        def num(p):
            return r.choice([f"{p}n", f"{p}id", str(r.randint(-6, 6)), f"({p}n + {r.randint(-2, 2)})", f"({p}id % {r.randint(2, 7)})", f"-{p}n", f"abs({p}n)", "NULL", f"{p}n * 2"])

        def cond(p, k=0):
            if k < 2 and r.random() < 0.5:
                x = f"({cond(p, k + 1)} {r.choice(['AND', 'OR'])} {cond(p, k + 1)})"
                return f"NOT {x}" if r.random() < 0.2 else x
            return r.choice([
                lambda: f"{num(p)} {r.choice(['=', '<>', '<', '<=', '>', '>='])} {num(p)}",
                lambda: f"{p}t {r.choice(['=', '<', '>='])} '{r.choice(['x', 'ab', 'Zé'])}'",
                lambda: f"{p}t {r.choice(['', 'NOT '])}LIKE '{r.choice(['%b%', 'a_', 'x', '%'])}'",
                lambda: f"{p}{r.choice(['n', 't'])} IS {r.choice(['', 'NOT '])}NULL",
                lambda: f"{p}n {r.choice(['', 'NOT '])}IN ({num(p)}, {r.randint(-5, 5)})",
                lambda: f"{p}n {r.choice(['', 'NOT '])}BETWEEN {r.randint(-5, 2)} AND {r.randint(-2, 5)}",
                lambda: f"{p}n IN (SELECT n FROM b WHERE id < {r.randint(0, 60)})",
            ])()

        def consulta():
            k = r.randrange(6)
            if k == 0:
                return f"SELECT id, n, r, t FROM a WHERE {cond('')} ORDER BY id {r.choice(['', 'DESC'])} LIMIT {r.randint(0, 50)} OFFSET {r.randint(0, 5)}"
            if k == 1:
                return f"SELECT a.id, b.id FROM a {r.choice(['', 'LEFT '])}JOIN b ON b.a = a.id AND {cond('b.')} WHERE {cond('a.')} ORDER BY a.id, b.id"
            if k == 2:
                return f"SELECT t, count(*), count(n), sum(n), min(r), max(n), avg(n) FROM a WHERE {cond('')} GROUP BY t ORDER BY t"
            if k == 3:
                return f"SELECT a.id, b.id FROM a, b WHERE a.n = b.n AND {cond('a.')} ORDER BY 1, 2"
            if k == 4:
                return f"SELECT DISTINCT n, CASE WHEN {cond('')} THEN 1 ELSE 0 END AS z FROM a ORDER BY n DESC, z"
            return f"SELECT n % 3 AS g, count(DISTINCT t) AS c FROM a GROUP BY g HAVING count(*) > {r.randint(0, 20)} ORDER BY c, g"

        for _ in range(4000):
            q = consulta()
            x, y = s.execute(q).fetchall(), u.execute(q).fetchall()
            self.assertEqual(x, y, q)


class Importador(Base):
    def test_importa(self):
        orig = os.path.join(self.pasta.name, "velho.db")
        s = sqlite3.connect(orig)
        s.executescript(
            """CREATE TABLE orgao (id INTEGER PRIMARY KEY AUTOINCREMENT, sigla VARCHAR(10) UNIQUE NOT NULL, ativo BOOLEAN DEFAULT 1);
            CREATE TABLE "order" (id INTEGER PRIMARY KEY, orgao_id INTEGER REFERENCES orgao(id), valor DECIMAL(10,2), criado DATETIME DEFAULT CURRENT_TIMESTAMP, misto TEXT);
            CREATE TABLE par (a INT, b TEXT, c BLOB, PRIMARY KEY (a, b));
            CREATE INDEX ix_valor ON "order" (valor);
            CREATE VIEW v AS SELECT 1;
            INSERT INTO orgao (sigla) VALUES ('AAA'), ('BBB');
            INSERT INTO "order" (orgao_id, valor, misto) VALUES (1, 10.5, 'x'), (1, 3, x'00'), (NULL, NULL, NULL), (99, 1, 'y');
            INSERT INTO par VALUES (1, 'x', x'00ff'), (1, 'y', NULL);"""
        )
        s.close()
        total, avisos = importar_sqlite.copiar(orig, self.arq, True, lambda *_: None)
        self.assertEqual(total, 8)
        u = umbu.connect(self.arq)
        self.assertEqual(u.execute('SELECT o.valor FROM (o:"order")-[:order_orgao_id]->(g:orgao) WHERE g.sigla = \'AAA\' ORDER BY 1').fetchall(), [(3.0,), (10.5,)])
        self.assertEqual(u.execute("SELECT ativo FROM orgao").fetchall(), [(True,), (True,)])
        self.assertEqual(u.execute("SELECT c FROM par WHERE a = 1 AND b = 'x'").fetchone(), (b"\x00\xff",))
        with self.assertRaises(umbu.IntegrityError):
            u.execute("INSERT INTO par VALUES (1, 'x', NULL)")
        u.close()
        for trecho in ("misto: mistura", "visão v", "1 linhas apontam", "DECIMAL"):
            self.assertTrue(any(trecho in a for a in avisos), (trecho, avisos))


class Programa(Base):
    def rodar(self, *args, entrada=None):
        p = subprocess.run([PROGRAMA, *args], input=entrada, capture_output=True, encoding="utf-8")
        return p.returncode, p.stdout, p.stderr

    def setUp(self):
        super().setUp()
        if not PROGRAMA:
            self.skipTest("sem o caminho do programa")

    def test_terminal(self):
        self.assertEqual(self.rodar(self.arq, entrada="\ufeffCREATE TABLE t (id INT PRIMARY KEY, n TEXT);\nINSERT INTO t VALUES (1, 'ação'), (2, NULL);\n")[0], 0)
        self.assertEqual(self.rodar(self.arq, "--json", "SELECT * FROM t")[1], '{"id":1,"n":"ação"}\n{"id":2,"n":null}\n')
        csv = os.path.join(self.pasta.name, "meus dados.csv")
        with open(csv, "w", encoding="utf-8-sig", newline="") as f:
            f.write('cep;valor;obs\r\n01310;1.5;"a ""b""; c"\r\n70000;2;\r\n')
        self.assertEqual(self.rodar(self.arq, f".importar {csv} precos"), (0, "2 registros importados para precos\n", ""))
        self.assertEqual(self.rodar(self.arq, "--csv", "SELECT * FROM precos")[1], 'cep,valor,obs\n01310,1.5,"a ""b""; c"\n70000,2.0,\n')
        cod, _, erro = self.rodar(self.arq, "SELECT * FROM nada")
        self.assertEqual(cod, 1)
        self.assertIn("não existe", erro)
        self.assertIn("íntegro", self.rodar(self.arq, ".verificar")[1])
        self.assertIn("CREATE TABLE t", self.rodar(self.arq, ".esquema")[1])


if __name__ == "__main__":
    if len(sys.argv) > 1 and os.path.exists(sys.argv[1]):
        PROGRAMA = os.path.abspath(sys.argv.pop(1))
    unittest.main()
