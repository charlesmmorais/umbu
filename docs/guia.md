# Guia do Umbu 0.1

Versão de teste. O formato do arquivo ainda pode mudar: use cópias dos seus dados, não o original.

## O que vem no pacote

| Arquivo | Para quê |
| --- | --- |
| `umbu.exe` | Terminal: cria bancos, executa comandos, importa CSV |
| `umbu.dll` e `umbu.h` | Usar o Umbu em C, C#, Delphi, Node e outras linguagens |
| `umbu.py` | Usar em Python, no estilo do módulo `sqlite3` |
| `importar_sqlite.py` | Copiar um banco SQLite para o Umbu |
| `comparar.py`, `testes.py` | Medir a velocidade e testar no seu computador |

Funciona em Windows de 64 bits, sem instalar nada. Deixe `umbu.dll` e `umbu.py` na pasta do seu sistema.

## Terminal

```
umbu dados.umbu
umbu dados.umbu "SELECT * FROM sensor"
umbu dados.umbu --json "SELECT * FROM sensor"
umbu dados.umbu ".importar precos.csv precos"
umbu dados.umbu ".ler comandos.sql"
```

Digite `.ajuda` dentro do terminal para ver os outros comandos.

## Trocar o SQLite pelo Umbu em Python

1. Copie os dados: `python importar_sqlite.py sistema.db sistema.umbu --arestas`
2. Leia os avisos do importador. Ele diz o que mudou ou ficou de fora.
3. No sistema, troque `import sqlite3` por `import umbu as sqlite3` e o nome do arquivo.

Como no `sqlite3`, é preciso chamar `commit()`. `row_factory = sqlite3.Row` também funciona.

**Diferenças que costumam aparecer**

- **Um arquivo, uma conexão.** Um segundo programa ou processo recebe "já está aberto". Em servidor web, use um
  processo só e uma conexão compartilhada entre as threads. Conexão por requisição só funciona se uma fechar antes de a outra abrir.
- **Tipos valem.** Uma coluna `INT` recusa texto. O SQLite aceitaria.
- **Chave estrangeira não existe.** `REFERENCES` dá erro. Use `CREATE EDGE`, que impede ligação com linha inexistente.
- **`PRAGMA` não existe**, nem `ON CONFLICT`, `RETURNING`, `UNION`, `EXISTS`, `WITH`, visões, gatilhos e funções de janela.
- **Consulta interna** só vale quando não depende da externa.
- **`LIKE`** ignora maiúsculas também em letras com acento.

## Linguagem

```sql
CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT NOT NULL, config DOC);
CREATE INDEX sensor_ativo ON sensor (config.ativo);
INSERT INTO sensor (nome, config) VALUES ('sala', {ativo: true, tags: ['a']});
SELECT nome, config.tags[0] FROM sensor WHERE config.ativo = true;
UPDATE sensor SET config.limite = 90 WHERE id = 1;
```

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

## Cópia de segurança

Feche o banco e copie o arquivo `.umbu`. Enquanto ele está aberto, o Windows pode impedir a leitura por outro programa.
