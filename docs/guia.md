# Guia do Umbu 0.3

Versão de teste. Use cópias dos seus dados, não o original. Bancos da 0.1 e da 0.2 abrem na 0.3.

## O que vem no pacote

| Arquivo | Para quê |
| --- | --- |
| `umbu.exe` | Terminal: cria bancos, executa comandos, importa CSV |
| `umbu.dll` e `umbu.h` | Usar o Umbu em C, C#, Delphi, Node e outras linguagens |
| `umbu-0.3.0-py3-none-win_amd64.whl` | Instalar no Python com `pip` |
| `umbu.py` | O mesmo módulo, para usar sem instalar |
| `importar_sqlite.py` | Copiar um banco SQLite para o Umbu |
| `comparar.py`, `testes.py` | Medir a velocidade e testar no seu computador |

Funciona em Windows de 64 bits, sem instalar nada. Em Python, rode `pip install umbu-0.3.0-py3-none-win_amd64.whl`
ou deixe `umbu.dll` e `umbu.py` na pasta do seu sistema.

## Terminal

```
umbu dados.umbu
umbu dados.umbu "SELECT * FROM sensor"
umbu dados.umbu --json "SELECT * FROM sensor"
umbu dados.umbu ".importar precos.csv precos"
umbu dados.umbu ".ler comandos.sql"
```

Digite `.ajuda` dentro do terminal para ver os outros comandos.

## Senha, só leitura e cópia

```
umbu --senha dados.umbu                     cria com senha, ou pede a senha de um que já tem
umbu --so-leitura dados.umbu
umbu dados.umbu ".copiar copia.umbu"        cópia de segurança, com a mesma senha
umbu dados.umbu ".copiar novo.umbu com-senha"
```

```python
db = umbu.connect("dados.umbu", password=senha, query_timeout=10)
db.backup("copia.umbu")
db.change_password(nova)
```

Para pôr senha em um banco que não tem, faça uma cópia com senha. Não há como recuperar uma senha perdida.
Em servidor, guarde a senha em uma variável de ambiente; o terminal lê `UMBU_SENHA`. Leia também `SECURITY.md`.

A cópia pode ser feita com o banco em uso. Ela leva a última versão confirmada, sem o histórico, e não substitui
um arquivo que já existe.

## Trocar o SQLite pelo Umbu em Python

1. Copie os dados: `python importar_sqlite.py sistema.db sistema.umbu`
   (instalado por `pip`: `python -m umbu.importar_sqlite sistema.db sistema.umbu`).
2. Leia os avisos do importador. Ele diz o que mudou ou ficou de fora.
3. No sistema, troque `import sqlite3` por `import umbu as sqlite3` e o nome do arquivo.

Como no `sqlite3`, é preciso chamar `commit()`. `row_factory = sqlite3.Row` também funciona.

**Conexões.** Um programa pode abrir várias conexões ao mesmo arquivo, como uma por requisição. Uma grava por vez,
e as outras esperam até `timeout`. Um segundo programa não abre o arquivo enquanto o primeiro o usa. Em servidor
web, use um processo com várias threads, e mantenha uma conexão aberta durante a vida do programa: abrir com senha
leva um instante, de propósito.

**Diferenças que costumam aparecer**

- **Tipos valem.** Uma coluna `INT` recusa `'abc'`. O SQLite aceitaria. `'5'` vira 5, como lá.
- **Chave estrangeira já vem ligada.** `PRAGMA foreign_keys = OFF` desliga na conexão.
- **`INSERT OR REPLACE`** com a mesma chave mantém o que aponta para a linha; o SQLite apagaria em cascata.
- **`INSERT OR IGNORE`** ignora só valor repetido. `NOT NULL` e `CHECK` dão erro.
- **`lastrowid`** em tabela com chave `TEXT` devolve a chave.
- **Comparações** devolvem `True` e `False`, que em Python valem 1 e 0.
- **Sem `ORDER BY`**, a ordem das linhas pode ser outra.
- **Não há** visões, gatilhos, `RETURNING`, funções de janela, `INTERSECT`, `EXCEPT` nem `WITH RECURSIVE`. Para árvores, use arestas.
- **`LIKE`** ignora maiúsculas também em letras com acento. `COLLATE NOCASE` só de A a Z, como no SQLite.

## Linguagem

```sql
CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT NOT NULL, config DOC);
CREATE INDEX sensor_ativo ON sensor (config.ativo);
INSERT INTO sensor (nome, config) VALUES ('sala', {ativo: true, tags: ['a']});
SELECT nome, config.tags[0] FROM sensor WHERE config.ativo = true;
UPDATE sensor SET config.limite = 90 WHERE id = 1;
```

Regras do esquema, como no SQLite:

```sql
CREATE TABLE leitura (
  sensor INT NOT NULL REFERENCES sensor(id) ON DELETE CASCADE,
  quando TEXT NOT NULL, valor REAL CHECK (valor > -50),
  PRIMARY KEY (sensor, quando));
INSERT INTO leitura VALUES (1, '2027-01-01', 20) ON CONFLICT (sensor, quando) DO UPDATE SET valor = excluded.valor;
WITH media AS (SELECT sensor, avg(valor) AS m FROM leitura GROUP BY sensor)
SELECT nome, (SELECT m FROM media WHERE sensor = s.id) FROM sensor s WHERE EXISTS (SELECT 1 FROM leitura WHERE sensor = s.id);
```

Crie índice nas colunas de chave estrangeira das tabelas grandes: apagar na tabela principal procura por elas.

Tipos: `INT`, `REAL`, `TEXT`, `BOOL`, `BLOB` e `DOC`. Datas são `TEXT`. Não há tipo decimal: guarde dinheiro em centavos, como `INT`.

### Grafos

```sql
CREATE EDGE alimenta FROM sensor TO motor (vazao REAL);
INSERT EDGE alimenta FROM 1 TO 7 VALUES (2.5);
SELECT s.nome, a.vazao, m.nome FROM (s:sensor)-[a:alimenta]->(m:motor) WHERE m.id = 7;
SELECT p.nome FROM (c:pessoa)-[:chefia]->{1,5}(p:pessoa) WHERE c.id = 1;
DELETE EDGE alimenta FROM 1 TO 7;
DETACH DELETE FROM sensor WHERE id = 1;
```

Uma aresta também pode ser lida como tabela, com as colunas `origem` e `destino`.
Em caminhos de vários saltos, nenhuma aresta se repete, e cada caminho gera uma linha. Use `DISTINCT` para ver cada nó uma vez.

### Passado

```sql
SELECT * FROM sensor AS OF COMMIT 42;
SELECT * FROM sensor AS OF '2027-01-01 08:00';
```

O horário é em UTC. O histórico dura até a próxima compactação, que o Umbu faz sozinho quando o arquivo
cresce demais (a partir de 64 MB). `SET AUTO_COMPACT OFF` desliga isso enquanto a conexão estiver aberta; `COMPACT` faz na hora.

### Outros comandos

`BEGIN`, `COMMIT`, `ROLLBACK`, `ALTER TABLE t ADD COLUMN`, `DROP TABLE`, `DROP INDEX`, `DROP EDGE`, `EXPLAIN SELECT` e `CHECK`, que confere o arquivo inteiro.

## DLL em C#

```csharp
[DllImport("umbu.dll")] static extern IntPtr umbu_abrir([MarshalAs(UnmanagedType.LPUTF8Str)] string caminho, out IntPtr erro);
[DllImport("umbu.dll")] static extern IntPtr umbu_executar(IntPtr b, [MarshalAs(UnmanagedType.LPUTF8Str)] string sql, [MarshalAs(UnmanagedType.LPUTF8Str)] string param);
[DllImport("umbu.dll")] static extern void umbu_liberar(IntPtr texto);
[DllImport("umbu.dll")] static extern void umbu_fechar(IntPtr b);

var b = umbu_abrir("dados.umbu", out var erro);
var r = umbu_executar(b, "SELECT * FROM sensor WHERE id = ?", "[1]");
Console.WriteLine(Marshal.PtrToStringUTF8(r));
umbu_liberar(r);
umbu_fechar(b);
```

A resposta é sempre JSON. Binários vão e voltam como `{"$blob": "00ff"}`.

Para abrir com senha ou limite de tempo, use `umbu_abrir_com`. As outras funções estão em `umbu.h`.
