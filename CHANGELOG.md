# Mudanças

## 0.3.0

**Velocidade e tamanho**

- Carga em lote, busca e leitura mais rápidas. Os números estão no `README.md`.
- Formato 3 do arquivo: começo comum das chaves gravado uma vez e números e textos curtos menores.
- Comandos repetidos não são lidos de novo, e a consulta só monta as colunas que usa.

**O que muda para quem usava a 0.2**

- Bancos da 0.1 e da 0.2 abrem e continuam no formato deles. `COMPACT` passa um banco da 0.2 ao formato novo.
  A compactação automática também. Um banco no formato 3 não abre em versões anteriores.
- `executemany` com erro desfaz o lote inteiro, também dentro de uma transação.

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
