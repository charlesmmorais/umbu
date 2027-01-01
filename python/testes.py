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

    def test_varias_conexoes(self):
        a, b = umbu.connect(self.arq), umbu.connect(self.arq, timeout=0.1)
        a.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, x INT)")
        a.execute("INSERT INTO t (x) VALUES (1)")
        self.assertEqual(b.execute("SELECT count(*) FROM t").fetchone(), (0,))  # ainda não confirmado
        with self.assertRaises(umbu.OperationalError):
            b.execute("INSERT INTO t (x) VALUES (2)")
        a.commit()
        self.assertEqual(b.execute("SELECT count(*) FROM t").fetchone(), (1,))
        b.execute("INSERT INTO t (x) VALUES (2)")
        b.close()  # sem commit: descarta e passa a vez
        a.execute("INSERT INTO t (x) VALUES (3)")
        a.commit()
        self.assertEqual(a.execute("SELECT x FROM t ORDER BY id").fetchall(), [(1,), (3,)])
        outro = "import umbu, sys; umbu.connect(sys.argv[1], timeout=0)"
        pasta = os.path.dirname(os.path.abspath(__file__))
        self.assertIn("outro programa", subprocess.run([sys.executable, "-X", "utf8", "-c", outro, self.arq], capture_output=True, encoding="utf-8", cwd=pasta).stderr)
        a.close()

        def grava():
            db = umbu.connect(self.arq, timeout=30)
            for _ in range(40):
                with db:
                    db.execute("UPDATE t SET x = x + 1 WHERE id = 1")
            db.close()
        ts = [threading.Thread(target=grava) for _ in range(5)]
        [x.start() for x in ts]
        [x.join() for x in ts]
        db = umbu.connect(self.arq)
        self.assertEqual(db.execute("SELECT x FROM t WHERE id = 1").fetchone(), (201,))
        db.close()

    def test_senha(self):
        db = umbu.connect(self.arq, password="çegredo 1")
        db.execute("CREATE TABLE cofre (x TEXT)")
        db.executemany("INSERT INTO cofre VALUES (?)", [("CONTEUDO-SECRETO",)] * 500)
        db.commit()
        for errada in (None, "", "çegredo 2"):
            with self.assertRaises(umbu.PasswordError):
                umbu.connect(self.arq, password=errada)
        copia, aberta, outra = (os.path.join(self.pasta.name, n) for n in ("copia.umbu", "aberta.umbu", "outra.umbu"))
        db.backup(copia)
        db.backup(aberta, password=None)
        db.backup(outra, password="b")
        with self.assertRaises(umbu.Error):
            db.backup(copia)  # não substitui
        db.change_password("nova")
        db.close()
        for errada in (None, "çegredo 1"):
            with self.assertRaises(umbu.PasswordError):
                umbu.connect(self.arq, password=errada)
        for arq, senha in ((self.arq, "nova"), (copia, "çegredo 1"), (aberta, None), (outra, "b")):
            db = umbu.connect(arq, password=senha)
            self.assertEqual(db.execute("SELECT count(*) FROM cofre WHERE x = 'CONTEUDO-SECRETO'").fetchone(), (500,))
            db.execute("CHECK")
            db.close()
            with open(arq, "rb") as f:
                b = f.read()
            self.assertEqual(any(p in b for p in (b"SECRETO", b"cofre", b"colunas")), senha is None, arq)
        self.assertEqual(sorted(os.listdir(self.pasta.name)), sorted(["ação teste.umbu", "copia.umbu", "aberta.umbu", "outra.umbu"]))

    def test_so_leitura(self):
        with self.assertRaises(umbu.Error):
            umbu.connect(self.arq, read_only=True)
        self.assertFalse(os.path.exists(self.arq))
        db = umbu.connect(self.arq)
        db.execute("CREATE TABLE t (x INT)")
        db.close()
        with open(self.arq, "rb") as f:
            antes = f.read()
        db = umbu.connect(self.arq, read_only=True)
        self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone(), (0,))
        for q in ("INSERT INTO t VALUES (1)", "DROP TABLE t", "COMPACT", "PRAGMA user_version = 3"):
            with self.assertRaises(umbu.Error):
                db.execute(q)
        pasta = os.path.dirname(os.path.abspath(__file__))
        outro = "import umbu, sys; print(umbu.connect(sys.argv[1], read_only=True).execute('SELECT count(*) FROM t').fetchone())"
        self.assertEqual(subprocess.run([sys.executable, "-c", outro, self.arq], capture_output=True, text=True, cwd=pasta).stdout, "(0,)\n")
        db.close()
        with open(self.arq, "rb") as f:
            self.assertEqual(f.read(), antes)

    def test_limite_de_tempo(self):
        db = umbu.connect(self.arq, query_timeout=0.3)
        db.execute("CREATE TABLE t (x INT)")
        db.executemany("INSERT INTO t VALUES (?)", [(i,) for i in range(1000)])
        db.commit()
        demorada = "SELECT count(*) FROM t a, t b, t c WHERE a.x + b.x + c.x = 7"
        for q in (demorada, f"UPDATE t SET x = ({demorada})"):
            ini = time.time()
            with self.assertRaises(umbu.OperationalError):
                db.execute(q)
            self.assertLess(time.time() - ini, 2)
        self.assertEqual(db.execute("SELECT sum(x) FROM t").fetchone(), (499500,))
        db.close()
        db = umbu.connect(self.arq)
        threading.Timer(0.3, db.interrupt).start()
        with self.assertRaises(umbu.OperationalError):
            db.execute(demorada)
        self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone(), (1000,))
        db.close()

    def test_lote(self):
        db = umbu.connect(self.arq, autocommit=True)
        db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, x INT)")
        with self.assertRaises(umbu.IntegrityError):
            db.executemany("INSERT INTO t VALUES (?, ?)", ((min(i, 11_000), i) for i in range(12_000)))
        self.assertEqual(db.execute("SELECT count(*) FROM t").fetchone(), (0,))
        self.assertEqual(db.executemany("INSERT INTO t VALUES (?, ?)", ((i, i) for i in range(12_000))).rowcount, 12_000)
        self.assertFalse(db.in_transaction)
        db.row_factory = umbu.Row
        l = db.execute("SELECT count(*) AS count, 1 AS Índice FROM t").fetchone()
        self.assertEqual((l["COUNT"], l["Índice"], l[-1], list(l), dict(l), len(l)), (12_000, 1, 1, [12_000, 1], {"count": 12_000, "Índice": 1}, 2))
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


REGRAS = """
CREATE TABLE mae (id INTEGER PRIMARY KEY, cod TEXT NOT NULL UNIQUE COLLATE NOCASE, n INTEGER CHECK (n < 50), k1 INTEGER, k2 TEXT, UNIQUE (k1, k2));
CREATE TABLE filha (id INTEGER PRIMARY KEY, mae_id INTEGER REFERENCES mae(id) ON DELETE CASCADE, k1 INTEGER, k2 TEXT, aberta INTEGER DEFAULT 0,
  CHECK (aberta IN (0, 1)), FOREIGN KEY (k1, k2) REFERENCES mae (k1, k2));
CREATE UNIQUE INDEX uma_aberta ON filha (mae_id) WHERE aberta = 1;
CREATE TABLE neta (id INTEGER PRIMARY KEY, filha_id INTEGER REFERENCES filha ON DELETE SET NULL, cod TEXT REFERENCES mae(cod), pai INTEGER REFERENCES neta(id) ON DELETE CASCADE);
CREATE TABLE par (a INTEGER NOT NULL, b TEXT NOT NULL, v TEXT, PRIMARY KEY (a, b));
"""


class RegrasIguaisAoSqlite(Base):
    """Mudanças sorteadas nos dois bancos: as mesmas são aceitas, e as tabelas ficam iguais."""

    def test_mudancas(self):
        for semente in range(6):
            r = random.Random(semente)
            s, u = sqlite3.connect(":memory:"), umbu.connect(":memory:")
            s.execute("PRAGMA foreign_keys = ON")
            for db in (s, u):
                db.executescript(REGRAS)
            cod = lambda: r.choice(["Ana", "ANA", "bia", "Bia", "céu", "CÉU", "d", "D", "e", "f", "G", "h"])
            num = lambda a=0, b=12: r.choice([None, *range(a, b), *range(a, b)])
            k2 = lambda: r.choice(["x", "y", "X", None])
            aceitas = 0
            for passo in range(1500):
                op = r.randrange(16)
                q, p = [
                    lambda: ("INSERT INTO mae (cod, n, k1, k2) VALUES (?, ?, ?, ?)", (cod(), r.randint(0, 55), num(0, 4), k2())),
                    lambda: ("INSERT INTO mae VALUES (?, ?, ?, ?, ?)", (r.randint(1, 12), cod(), num(), num(0, 4), k2())),
                    lambda: ("INSERT INTO filha (mae_id, k1, k2, aberta) VALUES (?, ?, ?, ?)", (num(1), num(0, 4), k2(), r.choice([0, 0, 1, 1, 2]))),
                    lambda: ("INSERT INTO filha (mae_id) VALUES (?)", (str(r.randint(1, 12)),)),
                    lambda: ("INSERT INTO neta (filha_id, cod, pai) VALUES (?, ?, ?)", (num(1, 20), r.choice([None, cod()]), num(1, 15))),
                    lambda: ("DELETE FROM mae WHERE id = ?", (num(1),)),
                    lambda: ("DELETE FROM mae WHERE cod = ?", (cod(),)),
                    lambda: ("DELETE FROM filha WHERE id = ?", (num(1, 20),)),
                    lambda: ("DELETE FROM neta WHERE id = ?", (num(1, 20),)),
                    lambda: ("UPDATE mae SET cod = ?, k1 = ?, n = n + 1 WHERE id = ?", (cod(), num(0, 4), num(1))),
                    lambda: ("UPDATE filha SET aberta = ?, mae_id = ? WHERE id = ?", (r.randint(0, 1), num(1), num(1, 20))),
                    lambda: ("UPDATE mae SET id = ? WHERE id = ?", (r.randint(1, 15), num(1))),
                    lambda: ("INSERT INTO par VALUES (?, ?, ?) ON CONFLICT (a, b) DO UPDATE SET v = v || excluded.v, a = par.a WHERE length(v) < 9", (r.randint(0, 4), r.choice("xyX"), cod())),
                    lambda: ("INSERT INTO mae (cod, n) VALUES (?, ?) ON CONFLICT (cod) DO UPDATE SET n = excluded.n, k1 = excluded.n % 4", (cod(), r.randint(0, 52))),
                    lambda: ("INSERT OR IGNORE INTO par SELECT k1, k2, cod FROM mae WHERE k1 IS NOT NULL AND k2 IS NOT NULL AND n > ?", (num(),)),
                    lambda: (r.choice(["INSERT OR REPLACE INTO neta (id, cod) VALUES (?, ?)", "INSERT INTO neta (id, cod) VALUES (?, ?) ON CONFLICT DO NOTHING"]), (r.randint(100, 110), r.choice([None, cod()]))),
                ][op]()
                erros = []
                for db, falha in ((s, sqlite3.IntegrityError), (u, umbu.IntegrityError)):
                    try:
                        erros.append(db.execute(q, p).rowcount)
                    except falha:
                        erros.append("recusada")
                self.assertEqual(*erros, (semente, passo, q, p))
                aceitas += erros[0] != "recusada"
                for tab in ("mae", "filha", "neta", "par"):
                    c = f"SELECT * FROM {tab} ORDER BY 1, 2"
                    self.assertEqual(s.execute(c).fetchall(), u.execute(c).fetchall(), (semente, passo, q, p))
                if r.random() < 0.1:
                    for db in (s, u):
                        r.seed(passo) or (db.commit if passo % 3 else db.rollback)()
            self.assertGreater(aceitas, 400)
            u.commit()
            u.execute("CHECK")
            self.assertEqual(u.execute("PRAGMA foreign_key_check").fetchall(), [])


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
            k = r.randrange(15)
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
            sub = r.choice(["b.a = a.id", "b.n = a.n", "b.t = a.t", "b.n < a.n", "b.a = a.id AND b.n > a.n"])
            if k == 6:
                return f"SELECT id, (SELECT {r.choice(['count(*)', 'max(t)', 'sum(n)'])} FROM b WHERE {sub} AND {cond('b.')}) AS z FROM a WHERE {cond('a.')} ORDER BY z, id"
            if k == 7:
                return f"SELECT id FROM a WHERE {r.choice(['', 'NOT '])}EXISTS (SELECT 1 FROM b WHERE {sub} AND {cond('b.')}) ORDER BY id"
            if k == 8:
                return f"SELECT id FROM a WHERE n {r.choice(['', 'NOT '])}IN (SELECT n FROM b WHERE {sub}) OR {cond('')} ORDER BY id"
            if k == 9:
                u = r.choice(["UNION", "UNION ALL"])
                return f"SELECT n, t FROM a WHERE {cond('')} {u} SELECT n, t FROM b WHERE {cond('')} {u} SELECT 1, 'x' ORDER BY 1, 2 LIMIT {r.randint(1, 80)}"
            if k == 10:
                return f"WITH x AS (SELECT n, count(*) AS q FROM a WHERE {cond('')} GROUP BY n), y(m, z) AS (SELECT n, t FROM b WHERE {cond('')}) SELECT x.n, q, z FROM x LEFT JOIN y ON m = n ORDER BY 1, 2, 3"
            if k == 11:
                f = r.choice(["min", "max"])
                return f"SELECT t, {f}(id), n, r FROM a WHERE {cond('')} GROUP BY t ORDER BY t"
            if k == 12:
                v = r.choice(["'3'", "' 3'", "'3.0'", "'abc'", "'-2'"])
                return f"SELECT id FROM a WHERE n {r.choice(['=', '<', '>=', '<>'])} {v} OR t {r.choice(['=', '>'])} {r.randint(0, 3)} ORDER BY id"
            if k == 13:
                return f"SELECT id, t FROM a WHERE t {r.choice(['=', '<', '>=', 'IN'])} ('{r.choice(['X', 'AB', 'zé', 'Y'])}') COLLATE NOCASE ORDER BY t COLLATE NOCASE DESC, id".replace("IN (", "= (")
            if k == 14:
                return f"SELECT x.id, (SELECT count(*) FROM b WHERE b.a = x.id AND EXISTS (SELECT 1 FROM a z WHERE z.n = b.n AND z.id <> x.id)) FROM a x WHERE {cond('x.')} ORDER BY x.id"
            return f"SELECT n % 3 AS g, count(DISTINCT t) AS c FROM a GROUP BY g HAVING count(*) > {r.randint(0, 20)} ORDER BY c, g"

        for _ in range(8000):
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
        for trecho in ("misto: mistura", "visão v", "1 linhas apontam", "DECIMAL", "1 linhas sem correspondente"):
            self.assertTrue(any(trecho in a for a in avisos), (trecho, avisos))

    def test_estrutura_completa(self):
        orig = os.path.join(self.pasta.name, "velho.db")
        s = sqlite3.connect(orig)
        s.executescript(REGRAS + "INSERT INTO mae VALUES (1, 'Ana', 3, 1, 'x'); INSERT INTO filha VALUES (1, 1, 1, 'x', 1); PRAGMA user_version = 7;")
        s.close()
        total, avisos = importar_sqlite.copiar(orig, self.arq, False, lambda *_: None)
        self.assertEqual((total, avisos), (2, []))
        u = umbu.connect(self.arq)
        self.assertEqual(u.execute("PRAGMA user_version").fetchone(), (7,))
        for ruim in ("INSERT INTO mae (cod) VALUES ('ANA')", "INSERT INTO mae (cod, n) VALUES ('b', 50)", "INSERT INTO filha (mae_id) VALUES (9)",
                     "INSERT INTO filha (mae_id, aberta) VALUES (1, 1)", "DROP TABLE mae", "UPDATE mae SET k2 = 'z'"):
            with self.assertRaises(umbu.IntegrityError, msg=ruim):
                u.execute(ruim)
        u.rollback()
        # O esquema que o programa mostra recria a mesma estrutura.
        u.close()
        if PROGRAMA:
            esq = lambda a: subprocess.run([PROGRAMA, a, ".esquema"], capture_output=True, encoding="utf-8").stdout
            novo = os.path.join(self.pasta.name, "novo.umbu")
            subprocess.run([PROGRAMA, novo], input=esq(self.arq), encoding="utf-8", check=True)
            self.assertEqual(esq(novo), esq(self.arq))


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
        copia = os.path.join(self.pasta.name, "cópia nova.umbu")
        os.environ["UMBU_SENHA_NOVA"] = "abc"
        self.assertEqual(self.rodar(self.arq, f".copiar {copia} com-senha")[0], 0)
        del os.environ["UMBU_SENHA_NOVA"]
        self.assertIn("protegido por senha", self.rodar(copia, "SELECT 1")[2])
        os.environ["UMBU_SENHA"] = "abc"
        self.assertEqual(self.rodar("--so-leitura", copia, "--json", "SELECT n FROM t WHERE id = 1")[1], '{"n":"ação"}\n')
        del os.environ["UMBU_SENHA"]
        self.assertEqual(self.rodar("--senha=abc", copia)[0], 1)


if __name__ == "__main__":
    if len(sys.argv) > 1 and os.path.exists(sys.argv[1]):
        PROGRAMA = os.path.abspath(sys.argv.pop(1))
    unittest.main()
