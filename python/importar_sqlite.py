"""Copia um banco SQLite para um banco Umbu novo. O SQLite não é alterado.

Uso:  python importar_sqlite.py sistema.db sistema.umbu [--arestas]

Com --arestas, cada chave estrangeira simples também vira uma aresta, para
consultar as ligações como grafo.
"""

import os
import re
import sqlite3
import sys

import umbu


def aspas(n):
    return '"' + n.replace('"', '""') + '"'


def tipo_de(declarado, achados):
    """Tipo no Umbu e se os valores precisam virar texto."""
    d = (declarado or "").upper()
    achados = achados - {"null"}
    if "BOOL" in d and achados <= {"integer"}:
        t = "BOOL"
    elif "INT" in d:
        t = "INT"
    elif any(x in d for x in ("REAL", "FLOA", "DOUB", "NUMERIC", "DECIMAL")):
        t = "REAL"
    elif "BLOB" in d:
        t = "BLOB"
    elif "JSON" in d or any(x in d for x in ("CHAR", "TEXT", "CLOB", "DATE", "TIME")):
        t = "TEXT"
    else:
        t = {"integer": "INT", "real": "REAL", "blob": "BLOB"}.get(next(iter(achados), "text"), "TEXT") if len(achados) < 2 else "TEXT"
    cabe = {"INT": {"integer"}, "BOOL": {"integer"}, "REAL": {"integer", "real"}, "TEXT": {"text"}, "BLOB": {"blob"}}[t]
    if achados <= cabe:
        return t, False
    return "TEXT", True


def copiar(origem, destino, arestas=False, diga=print):
    if not os.path.exists(origem):
        raise SystemExit(f"não achei {origem}")
    if os.path.exists(destino):
        raise SystemExit(f"{destino} já existe; escolha outro nome ou apague o arquivo")
    s = sqlite3.connect(f"file:{os.path.abspath(origem).replace('?', '%3f').replace('#', '%23')}?mode=ro", uri=True)
    u = umbu.connect(destino)
    avisos, total, ligacoes, chaves = [], 0, [], {}
    try:
        u.execute("BEGIN")
        tabelas = [n for (n,) in s.execute("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY rowid")]
        for t in tabelas:
            cols = [c for c in s.execute(f"PRAGMA table_xinfo({aspas(t)})") if c[6] == 0]
            pk = [c[1] for c in sorted((c for c in cols if c[5]), key=lambda c: c[5])]
            defs, converte = [], []
            for _, nome, declarado, nao_nulo, padrao, eh_pk, _ in cols:
                achados = {x for (x,) in s.execute(f"SELECT DISTINCT typeof({aspas(nome)}) FROM {aspas(t)}")}
                tipo, texto = tipo_de(declarado, achados)
                if tipo == "BOOL" and s.execute(f"SELECT 1 FROM {aspas(t)} WHERE {aspas(nome)} NOT IN (0, 1) LIMIT 1").fetchone():
                    tipo = "INT"
                if texto:
                    avisos.append(f"{t}.{nome}: mistura tipos ({', '.join(sorted(achados))}); virou TEXT")
                elif re.search("NUMERIC|DECIMAL", declarado or "", re.I):
                    avisos.append(f"{t}.{nome}: {declarado} virou REAL; confira valores em dinheiro")
                converte.append(texto)
                d = f"{aspas(nome)} {tipo}"
                if pk == [nome]:
                    if tipo in ("INT", "TEXT"):
                        d += " PRIMARY KEY"
                        chaves[t.lower()] = nome
                    else:
                        d += " UNIQUE NOT NULL"
                        avisos.append(f"{t}.{nome}: chave {tipo} virou UNIQUE")
                elif nao_nulo:
                    d += " NOT NULL"
                if padrao is not None:
                    p = str(padrao).strip("() ")
                    if re.fullmatch(r"-?\d+(\.\d+)?|'(?:[^']|'')*'|NULL|TRUE|FALSE|CURRENT_TIMESTAMP", p, re.I):
                        d += f" DEFAULT {p}"
                    else:
                        avisos.append(f"{t}.{nome}: DEFAULT {padrao} ficou de fora")
                defs.append(d)
            if len(pk) > 1:
                defs.append(f"PRIMARY KEY ({', '.join(map(aspas, pk))})")
            u.execute(f"CREATE TABLE {aspas(t)} ({', '.join(defs)})")

            nomes = ", ".join(aspas(c[1]) for c in cols)
            ins = f"INSERT INTO {aspas(t)} ({nomes}) VALUES ({', '.join('?' * len(cols))})"
            n = 0
            for linha in s.execute(f"SELECT {nomes} FROM {aspas(t)}"):
                u.execute(ins, [str(v) if c and v is not None else v for v, c in zip(linha, converte)])
                n += 1
            total += n
            feitos = u.execute(f"SELECT count(*) FROM {aspas(t)}").fetchone()[0]
            if feitos != n:
                raise RuntimeError(f"{t}: o SQLite tem {n} linhas e o Umbu ficou com {feitos}")
            diga(f"  {t}: {n} linhas")

            for _, ix, unico, org, parcial in s.execute(f"PRAGMA index_list({aspas(t)})").fetchall():
                if org == "pk":
                    continue
                campos = [c[2] for c in s.execute(f"PRAGMA index_info({aspas(ix)})")]
                if parcial or None in campos:
                    avisos.append(f"índice {ix}: parcial ou com expressão; ficou de fora")
                    continue
                nome = ix if org == "c" else f"{t}_{'_'.join(campos)}_unico"
                u.execute(f"CREATE {'UNIQUE ' if unico else ''}INDEX {aspas(nome)} ON {aspas(t)} ({', '.join(map(aspas, campos))})")

            grupos = {}
            for fk in s.execute(f"PRAGMA foreign_key_list({aspas(t)})"):
                grupos.setdefault(fk[0], []).append(fk)
            for g in grupos.values():
                if len(g) == 1:
                    ligacoes.append((t, g[0][3], g[0][2], g[0][4]))
                else:
                    avisos.append(f"{t}: chave estrangeira composta para {g[0][2]}; ficou só como colunas")

        for t, coluna, alvo, campo in ligacoes:
            if not arestas:
                avisos.append(f"{t}.{coluna} -> {alvo}: o Umbu não confere chave estrangeira; use --arestas para criar a ligação")
                continue
            a, b = chaves.get(t.lower()), chaves.get(alvo.lower())
            if not a or not b or (campo and campo.lower() != b.lower()):
                avisos.append(f"{t}.{coluna} -> {alvo}: sem chave simples nas duas pontas; não virou aresta")
                continue
            nome = f"{t}_{coluna}"
            u.execute(f"CREATE EDGE {aspas(nome)} FROM {aspas(t)} TO {aspas(alvo)}")
            n = soltas = 0
            pares = s.execute(
                f"SELECT x.{aspas(a)}, x.{aspas(coluna)}, y.{aspas(b)} IS NOT NULL FROM {aspas(t)} x "
                f"LEFT JOIN {aspas(alvo)} y ON y.{aspas(b)} = x.{aspas(coluna)} WHERE x.{aspas(coluna)} IS NOT NULL"
            )
            for de, para, existe in pares:
                if existe:
                    u.execute(f"INSERT EDGE {aspas(nome)} FROM ? TO ?", (de, para))
                    n += 1
                else:
                    soltas += 1
            diga(f"  aresta {nome}: {n} ligações")
            if soltas:
                avisos.append(f"{t}.{coluna}: {soltas} linhas apontam para {alvo} inexistente")
        for tipo, nome in s.execute("SELECT type, name FROM sqlite_master WHERE type IN ('view', 'trigger')"):
            avisos.append(f"{'visão' if tipo == 'view' else 'gatilho'} {nome}: ficou de fora")
        u.commit()
    except BaseException:
        u.close()
        os.remove(destino)
        raise
    u.execute("CHECK")
    u.close()
    s.close()
    return total, avisos


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    if len(args) != 2:
        raise SystemExit(__doc__)
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="replace")
    total, avisos = copiar(args[0], args[1], "--arestas" in sys.argv)
    print(f"\n{total} linhas copiadas para {args[1]}")
    if avisos:
        print("\nConfira:")
        for a in avisos:
            print("  -", a)
