# Mudanças

## 0.2.0

**Segurança**

- Banco com senha: dados cifrados e autenticados com XChaCha20-Poly1305, e senha protegida por Argon2id.
- Modo só leitura, limite de tempo por comando e cancelamento por outra thread.
- Cópia de segurança com o banco aberto.
- Arquivo adulterado dá erro, sem derrubar nem prender o programa.

**SQL**

- Chaves estrangeiras simples e compostas, com `ON DELETE CASCADE` e `SET NULL`.
- `CHECK`, `COLLATE NOCASE`, índice único parcial e `ON CONFLICT DO UPDATE` ou `DO NOTHING`.
- `UNION`, `WITH`, `EXISTS`, `JOIN ... USING` e consultas internas que dependem da externa.
- `PRAGMA` `foreign_keys`, `foreign_key_check`, `table_info`, `table_list` e `user_version`.
- Comparação entre número e texto segue as regras do SQLite.

**Uso**

- Várias conexões ao mesmo arquivo dentro de um programa.
- Instalação por `pip`. O importador do SQLite traz chaves estrangeiras, `CHECK` e `NOCASE`.
- Carga em lote mais rápida.

**O que muda para quem usava a 0.1**

- Bancos da 0.1 abrem e continuam funcionando. Um banco criado na 0.2 não abre na 0.1.
- As colunas de uma `PRIMARY KEY` composta passam a ser `NOT NULL`.
- Em Python, `umbu.Row` deixou de ser uma tupla. Use `tuple(linha)` onde precisar de uma.
- Em Rust, `Banco` passou a ser uma conexão; `catalogo`, `historico` e `verificar` pedem `&mut`.

## 0.1.0

Primeira versão para computador: SQL, documentos, arestas, histórico, terminal, DLL e módulo Python.
