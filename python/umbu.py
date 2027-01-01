"""Umbu para Python: banco embarcado com SQL, documentos e grafos.

O uso imita o módulo sqlite3:

    import umbu
    db = umbu.connect("dados.umbu")                     # ou connect("dados.umbu", password="...")
    db.execute("CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT, config DOC)")
    db.execute("INSERT INTO sensor (nome, config) VALUES (?, ?)", ("sala", {"ativo": True}))
    db.commit()
    for nome, config in db.execute("SELECT nome, config FROM sensor WHERE config.ativo = true"):
        print(nome, config)

Um programa feito para o sqlite3 costuma funcionar com "import umbu as sqlite3".

Como no sqlite3, INSERT, UPDATE e DELETE abrem uma transação, e é preciso
chamar commit(). Com autocommit=True, cada comando é gravado na hora.

Deixe a umbu.dll na mesma pasta deste arquivo, ou informe o caminho dela na
variável de ambiente UMBU_DLL.
"""

import ctypes
import datetime
import json
import os
import re
import sys

__all__ = ["connect", "Connection", "Cursor", "Row", "Error", "OperationalError", "IntegrityError", "DatabaseError",
           "ProgrammingError", "PasswordError"]

apilevel = "2.0"
threadsafety = 1
paramstyle = "qmark"


class Error(Exception):
    """Qualquer erro do Umbu."""


class DatabaseError(Error):
    """Arquivo danificado ou que não é um banco Umbu."""


class OperationalError(DatabaseError):
    """Banco em uso, falha de disco ou comando inválido."""


class PasswordError(OperationalError):
    """Senha errada ou ausente."""


class IntegrityError(DatabaseError):
    """Regra do esquema violada: tipo, valor repetido, nulo, CHECK, chave estrangeira ou aresta."""


class ProgrammingError(DatabaseError):
    """Uso errado deste módulo."""


Binary = bytes
_TIPOS = {"corrompido": DatabaseError, "regra": IntegrityError, "senha": PasswordError}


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
        ("umbu_abrir_com", p, [t, t, ctypes.POINTER(p)]),
        ("umbu_executar", p, [p, t, t]),
        ("umbu_executar_varios", p, [p, t, t]),
        ("umbu_copiar", p, [p, t, t]),
        ("umbu_trocar_senha", p, [p, t]),
        ("umbu_cancelar", None, [p]),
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
    r = _ler_json(bruto.decode())
    if "erro" in r:
        raise _TIPOS.get(r["tipo"], OperationalError)(r["erro"])
    if b'"$blob"' in bruto:
        r["linhas"] = [[_de(v) for v in l] for l in r["linhas"]]
    return r


_ler_json = json.JSONDecoder().decode
_escrever_json = json.JSONEncoder(ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode


def _para(v):
    t = type(v)
    if t is str or t is float or v is None or (t is int and -(2**63) <= v < 2**63):
        return v
    if isinstance(v, (bytes, bytearray, memoryview)):
        return {"$blob": bytes(v).hex()}
    if isinstance(v, datetime.datetime):
        return v.isoformat(" ")
    if isinstance(v, (datetime.date, datetime.time)):
        return v.isoformat()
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


class Row:
    """Linha que aceita posição e nome: linha[0] ou linha["nome"]."""

    __slots__ = ("_v", "_c")

    def __init__(self, cursor, valores):
        self._v = tuple(valores)
        self._c = cursor._nomes

    def keys(self):
        return list(self._c[0])

    def __getitem__(self, k):
        if isinstance(k, str):
            try:
                return self._v[self._c[1][k.lower()]]
            except KeyError:
                raise IndexError(f"a coluna {k} não existe") from None
        return self._v[k]

    def __iter__(self):
        return iter(self._v)

    def __len__(self):
        return len(self._v)

    def __eq__(self, o):
        return isinstance(o, Row) and self._v == o._v and self._c[0] == o._c[0]

    def __hash__(self):
        return hash(self._v)

    def __repr__(self):
        return f"<umbu.Row {dict(zip(self._c[0], self._v))}>"


class Cursor:
    arraysize = 1

    def __init__(self, conexao):
        self.connection = conexao
        self.row_factory = conexao.row_factory
        self.description = None
        self.rowcount = -1
        self.lastrowid = None
        self._linhas = iter(())
        self._nomes = ((), {})

    def execute(self, sql, parametros=()):
        r = self.connection._executar(sql, parametros)
        cols = r["colunas"]
        cols = tuple(cols)
        guardado = self.connection._cabecalhos.get(cols)
        if guardado is None:
            indice = {}
            for i, c in enumerate(cols):
                indice.setdefault(c.lower(), i)
            if len(self.connection._cabecalhos) > 200:
                self.connection._cabecalhos.clear()
            guardado = self.connection._cabecalhos[cols] = (
                tuple((c, None, None, None, None, None, None) for c in cols) or None, (cols, indice))
        self.description, self._nomes = guardado
        self.rowcount = -1 if cols else r["afetadas"]
        if r["ultimo_id"] is not None:
            self.lastrowid = r["ultimo_id"]
        linhas = map(tuple, r["linhas"])
        f = self.row_factory
        self._linhas = (f(self, l) for l in linhas) if f else linhas
        return self

    def executemany(self, sql, lista):
        """Executa em lote, o que é bem mais rápido do que um execute() por linha."""
        self.rowcount = self.connection._varios(sql, lista)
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
    def __init__(self, caminho, timeout=5.0, *, password=None, read_only=False, query_timeout=None,
                 autocommit=False, isolation_level="DEFERRED"):
        self._p = None
        self._cabecalhos = {}
        self._caminho = os.fspath(caminho)
        self._opcoes = {"senha": password, "so_leitura": bool(read_only), "espera_ms": int(timeout * 1000),
                        "limite_ms": None if query_timeout is None else int(query_timeout * 1000)}
        self.row_factory = None
        self.isolation_level = None if autocommit else isolation_level
        self.total_changes = 0
        self._abrir()

    def _abrir(self):
        erro = ctypes.c_void_p()
        p = _dll.umbu_abrir_com(_texto(self._caminho), _texto(json.dumps(self._opcoes)), ctypes.byref(erro))
        if not p:
            _resposta(erro.value)
        self._p = p

    @property
    def autocommit(self):
        return self.isolation_level is None

    def _aberta(self):
        if not self._p:
            raise ProgrammingError("o banco já foi fechado")
        return self._p

    @staticmethod
    def _params(parametros):
        if isinstance(parametros, dict):
            return {k: _para(v) for k, v in parametros.items()}
        return [_para(v) for v in parametros]

    @staticmethod
    def _json(p):
        try:
            return _escrever_json(p).encode("utf-8")  # o JSON já escapa o caractere nulo
        except (TypeError, ValueError) as e:
            raise ProgrammingError(f"valor que não pode ser gravado, como infinito, NaN ou um tipo sem JSON: {e}") from e

    def _comecar(self, sql):
        if self.isolation_level is not None and _MUDA.match(sql) and not self.in_transaction:
            _resposta(_dll.umbu_executar(self._aberta(), b"BEGIN IMMEDIATE", None))

    def _executar(self, sql, parametros):
        p = self._json(self._params(parametros))
        self._comecar(sql)
        r = _resposta(_dll.umbu_executar(self._aberta(), _texto(sql), p))
        self.total_changes += r["afetadas"]
        return r

    def _varios(self, sql, lista):
        if not _MUDA.match(sql):
            raise ProgrammingError("executemany() só aceita INSERT, UPDATE e DELETE")
        self._comecar(sql)
        nossa = not self.in_transaction  # sem transação automática: o lote todo vale ou não vale
        if nossa:
            _resposta(_dll.umbu_executar(self._aberta(), b"BEGIN IMMEDIATE", None))
        n, lista = 0, iter(lista)
        try:
            while parte := [self._params(p) for _, p in zip(range(5000), lista)]:
                n += _resposta(_dll.umbu_executar_varios(self._aberta(), _texto(sql), self._json(parte)))["afetadas"]
        except BaseException:
            if nossa:
                self.rollback()
            raise
        if nossa:
            self.commit()
        self.total_changes += n
        return n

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

    def interrupt(self):
        """Cancela, de outra thread, o comando em curso."""
        _dll.umbu_cancelar(self._aberta())

    def backup(self, destino, **senha):
        """Cópia de segurança com o banco aberto, da última versão confirmada.

        destino é o caminho de um arquivo que ainda não existe ou, como no
        sqlite3, uma conexão a um banco vazio. A cópia usa a mesma senha; para
        outra, passe password="nova", e para nenhuma, password=None.
        """
        if set(senha) - {"password"}:
            raise ProgrammingError("backup() só aceita o destino e password")
        o = self._json({"senha": senha["password"]}) if senha else None
        if not isinstance(destino, Connection):
            _resposta(_dll.umbu_copiar(self._aberta(), _texto(os.fspath(destino)), o))
            return
        if destino._caminho == ":memory:" or destino.execute("PRAGMA table_list").fetchone():
            raise ProgrammingError("a conexão de destino precisa ser a de um arquivo vazio")
        destino.close()
        os.remove(destino._caminho)
        _resposta(_dll.umbu_copiar(self._aberta(), _texto(destino._caminho), o))
        destino._opcoes["senha"] = senha["password"] if senha else self._opcoes["senha"]
        destino._abrir()

    def change_password(self, nova):
        """Troca a senha de um banco que já tem senha. Esta deve ser a única conexão aberta."""
        _resposta(_dll.umbu_trocar_senha(self._aberta(), _texto(nova)))
        self._opcoes["senha"] = nova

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


def connect(database, timeout=5.0, *, password=None, read_only=False, query_timeout=None, autocommit=False,
            isolation_level="DEFERRED", check_same_thread=True):
    """Abre ou cria um banco. Use ":memory:" para um banco só na memória.

    Várias conexões do mesmo programa podem abrir o arquivo. Uma grava por vez, e
    a outra espera até timeout segundos. Outro programa só consegue abrir o
    arquivo depois que este o fecha, salvo se os dois usarem read_only=True.

    password        cria o banco com senha ou abre um que já tem
    read_only       não cria nem muda nada
    query_timeout   tempo máximo de cada comando, em segundos
    """
    return Connection(database, timeout, password=password, read_only=read_only, query_timeout=query_timeout,
                      autocommit=autocommit, isolation_level=isolation_level)
