"""Umbu para Python: banco embarcado com SQL, documentos e grafos.

O uso imita o módulo sqlite3:

    import umbu
    db = umbu.connect("dados.umbu")
    db.execute("CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT, config DOC)")
    db.execute("INSERT INTO sensor (nome, config) VALUES (?, ?)", ("sala", {"ativo": True}))
    db.commit()
    for nome, config in db.execute("SELECT nome, config FROM sensor WHERE config.ativo = true"):
        print(nome, config)

Como no sqlite3, INSERT, UPDATE e DELETE abrem uma transação, e é preciso
chamar commit(). Com autocommit=True, cada comando é gravado na hora.

Deixe a umbu.dll na mesma pasta deste arquivo, ou informe o caminho dela na
variável de ambiente UMBU_DLL.
"""

import ctypes
import datetime
import json
import math
import os
import re
import sys

__all__ = ["connect", "Connection", "Cursor", "Row", "Error", "OperationalError", "IntegrityError", "DatabaseError", "ProgrammingError"]

apilevel = "2.0"
threadsafety = 1
paramstyle = "qmark"


class Error(Exception):
    """Qualquer erro do Umbu."""


class DatabaseError(Error):
    """Arquivo danificado ou que não é um banco Umbu."""


class OperationalError(DatabaseError):
    """Banco em uso, falha de disco ou comando inválido."""


class IntegrityError(DatabaseError):
    """Regra do esquema violada: tipo, chave repetida, nulo ou aresta pendente."""


class ProgrammingError(DatabaseError):
    """Uso errado deste módulo."""


_TIPOS = {"corrompido": DatabaseError, "regra": IntegrityError}


def _carregar():
    nome = {"win32": "umbu.dll", "darwin": "libumbu.dylib"}.get(sys.platform, "libumbu.so")
    caminho = os.environ.get("UMBU_DLL") or os.path.join(os.path.dirname(os.path.abspath(__file__)), nome)
    if not os.path.exists(caminho):
        raise ImportError(f"não achei {caminho}; deixe a {nome} ao lado de umbu.py ou defina UMBU_DLL")
    try:
        d = ctypes.CDLL(caminho)
    except OSError as e:
        raise ImportError(f"não consegui carregar {caminho}: {e}. A DLL é de 64 bits e precisa de um Python de 64 bits.") from e
    p, t = ctypes.c_void_p, ctypes.c_char_p
    for nome, volta, args in [
        ("umbu_abrir", p, [t, ctypes.POINTER(p)]),
        ("umbu_executar", p, [p, t, t]),
        ("umbu_script", p, [p, t]),
        ("umbu_em_transacao", ctypes.c_int, [p]),
        ("umbu_liberar", None, [p]),
        ("umbu_fechar", None, [p]),
        ("umbu_versao", t, []),
    ]:
        f = getattr(d, nome)
        f.restype, f.argtypes = volta, args
    return d


_dll = _carregar()
version = _dll.umbu_versao().decode()


def _texto(s):
    b = s.encode("utf-8")
    if b"\0" in b:
        raise ProgrammingError("o texto não pode conter o caractere nulo")
    return b


def _resposta(ponteiro):
    if not ponteiro:
        raise OperationalError("a DLL não respondeu")
    try:
        bruto = ctypes.string_at(ponteiro)
    finally:
        _dll.umbu_liberar(ponteiro)
    r = json.loads(bruto)
    if "erro" in r:
        raise _TIPOS.get(r["tipo"], OperationalError)(r["erro"])
    return r


def _para(v):
    if isinstance(v, (bytes, bytearray, memoryview)):
        return {"$blob": bytes(v).hex()}
    if isinstance(v, datetime.datetime):
        return v.isoformat(" ")
    if isinstance(v, (datetime.date, datetime.time)):
        return v.isoformat()
    if isinstance(v, float) and not math.isfinite(v):
        raise ProgrammingError("infinito e NaN não podem ser gravados")
    if isinstance(v, int) and not -(2**63) <= v < 2**63:
        raise ProgrammingError("o número não cabe em INT (64 bits)")
    if v is None or isinstance(v, (bool, int, float, str, dict, list)):
        return v
    if isinstance(v, tuple):
        return list(v)
    raise ProgrammingError(f"não sei gravar {type(v).__name__}; converta antes para texto ou número")


def _de(v):
    if isinstance(v, dict) and len(v) == 1 and "$blob" in v:
        return bytes.fromhex(v["$blob"])
    return v


class Row(tuple):
    """Linha que aceita posição e nome: linha[0] ou linha["nome"]."""

    def __new__(cls, cursor, valores):
        r = super().__new__(cls, valores)
        r._nomes = [c[0] for c in cursor.description]
        return r

    def keys(self):
        return list(self._nomes)

    def __getitem__(self, k):
        if isinstance(k, str):
            for i, n in enumerate(self._nomes):
                if n.lower() == k.lower():
                    return tuple.__getitem__(self, i)
            raise IndexError(f"a coluna {k} não existe")
        return tuple.__getitem__(self, k)


class Cursor:
    arraysize = 1

    def __init__(self, conexao):
        self.connection = conexao
        self.row_factory = conexao.row_factory
        self.description = None
        self.rowcount = -1
        self.lastrowid = None
        self._linhas = iter(())

    def execute(self, sql, parametros=()):
        r = self.connection._executar(sql, parametros)
        cols = r["colunas"]
        self.description = tuple((c, None, None, None, None, None, None) for c in cols) or None
        self.rowcount = -1 if cols else r["afetadas"]
        if r["ultimo_id"] is not None:
            self.lastrowid = r["ultimo_id"]
        linhas = (tuple(_de(v) for v in l) for l in r["linhas"])
        f = self.row_factory
        self._linhas = (f(self, l) for l in linhas) if f else linhas
        return self

    def executemany(self, sql, lista):
        n = 0
        for p in lista:
            self.execute(sql, p)
            n += max(self.rowcount, 0)
        self.rowcount = n
        return self

    def executescript(self, sql):
        self.connection.executescript(sql)
        return self

    def __iter__(self):
        return self

    def __next__(self):
        return next(self._linhas)

    def fetchone(self):
        return next(self._linhas, None)

    def fetchmany(self, n=None):
        n = self.arraysize if n is None else n
        return [l for _, l in zip(range(n), self._linhas)]

    def fetchall(self):
        return list(self._linhas)

    def close(self):
        self._linhas = iter(())


_MUDA = re.compile(r"(?:\s+|--[^\n]*(?:\n|$)|/\*.*?\*/)*(?:INSERT|UPDATE|DELETE|REPLACE|DETACH)\b", re.I | re.S)


class Connection:
    def __init__(self, caminho, autocommit=False):
        self._p = None
        self.row_factory = None
        self.autocommit = autocommit
        erro = ctypes.c_void_p()
        p = _dll.umbu_abrir(_texto(os.fspath(caminho)), ctypes.byref(erro))
        if not p:
            _resposta(erro.value)
        self._p = p

    def _aberta(self):
        if not self._p:
            raise ProgrammingError("o banco já foi fechado")
        return self._p

    def _executar(self, sql, parametros):
        if isinstance(parametros, dict):
            p = {k: _para(v) for k, v in parametros.items()}
        else:
            p = [_para(v) for v in parametros]
        try:
            p = json.dumps(p, ensure_ascii=False, allow_nan=False)
        except (TypeError, ValueError) as e:
            raise ProgrammingError(f"o documento tem um valor que não cabe em JSON: {e}") from e
        if not self.autocommit and _MUDA.match(sql) and not self.in_transaction:
            _resposta(_dll.umbu_executar(self._aberta(), b"BEGIN", None))
        return _resposta(_dll.umbu_executar(self._aberta(), _texto(sql), _texto(p)))

    @property
    def in_transaction(self):
        return bool(_dll.umbu_em_transacao(self._aberta()))

    def cursor(self):
        self._aberta()
        return Cursor(self)

    def execute(self, sql, parametros=()):
        return self.cursor().execute(sql, parametros)

    def executemany(self, sql, lista):
        return self.cursor().executemany(sql, lista)

    def executescript(self, sql):
        """Grava o que estiver pendente e executa vários comandos."""
        self.commit()
        _resposta(_dll.umbu_script(self._aberta(), _texto(sql)))
        return self.cursor()

    def commit(self):
        if self.in_transaction:
            _resposta(_dll.umbu_executar(self._p, b"COMMIT", None))

    def rollback(self):
        if self.in_transaction:
            _resposta(_dll.umbu_executar(self._p, b"ROLLBACK", None))

    def close(self):
        """Fecha o banco. O que não teve commit() é descartado, como no sqlite3."""
        if self._p:
            _dll.umbu_fechar(self._p)
            self._p = None

    def __enter__(self):
        return self

    def __exit__(self, tipo, *_):
        if tipo is None:
            self.commit()
        else:
            self.rollback()

    def __del__(self):
        try:
            self.close()
        except Exception:
            pass


def connect(caminho, autocommit=False):
    """Abre ou cria um banco. Use ":memory:" para um banco só na memória.

    Só uma conexão por vez pode abrir o mesmo arquivo. Em um sistema com várias
    threads, compartilhe a mesma conexão.
    """
    return Connection(caminho, autocommit)
