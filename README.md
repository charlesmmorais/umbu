# Umbu

Banco de dados embarcado com SQL, documentos e grafos em um só motor, do ESP32 ao desktop.

**Situação:** versão 0.3, de teste, para computador. Tem senha, chaves estrangeiras e várias conexões, e roda
programas Python feitos para o `sqlite3`. Não passou por auditoria de segurança. No ESP32 só há medições e simulação, sem versão utilizável.

- [Guia de uso](docs/guia.md)
- [Visão e arquitetura](docs/visao.md)
- [Resultados dos cortes de energia](docs/resultados.md)
- [Segurança: o que a senha protege e o que não](SECURITY.md)
- [Mudanças por versão](CHANGELOG.md)

## Usar

O pacote para Windows sai em cada execução da verificação automática, na aba Actions, com o nome
`umbu-windows-x64`. Para compilar: `cargo build --release -p umbu`.

```sql
SELECT s.nome, s.config.limite, m.nome
FROM (s:sensor)-[:alimenta]->(m:motor)
WHERE s.config.ativo = true
AS OF COMMIT 42;
```

### Velocidade

`python comparar.py`, pela interface Python, no Windows do GitHub Actions. Uma medição; varia de um computador para outro.

| Carga | SQLite | Umbu 0.3 | Umbu 0.2 |
| --- | ---: | ---: | ---: |
| Inserir 50 mil linhas em uma transação | 128 ms | 296 ms | 592 ms |
| 200 commits, um por vez | 3530 ms | 630 ms | 664 ms |
| 2000 buscas pela chave | 51 ms | 26 ms | 28 ms |
| 500 buscas pelo índice | 28 ms | 43 ms | 68 ms |
| Somar a tabela inteira por grupo | 31 ms | 21 ms | 28 ms |
| Arquivo com o histórico | 2,7 MB | 4,1 MB | 6,7 MB |
| Arquivo compactado | 2,7 MB | 3,3 MB | não medido |

A coluna 0.2 é de outra execução. Em Linux, o SQLite também é mais rápido nas buscas pela chave.

### O que difere do documento de visão

- As consultas são interpretadas direto; o bytecode para o ESP32 ainda não existe.
- Cada commit é um registro único, com uma verificação que cobre tudo. O documento previa duas cópias do registro.
- O arquivo não troca de formato com o ekv, que é o candidato para o ESP32.

## O simulador

Ele roda uma carga de transações, corta a energia no meio de uma gravação, apagamento ou
sincronização, religa e compara o banco com um modelo. Depois do corte, o conteúdo precisa ser o do
último commit confirmado ou o do commit em andamento, e precisa continuar igual em um segundo boot.

```sh
cargo test --release                                 # versão curta, menos de um minuto
cargo run --release -p umbu-sim                      # bateria rápida, alguns minutos
cargo run --release -p umbu-sim -- --completo        # cerca de 100 mil cortes por motor
cargo run --release -p umbu-sim -- --completo ekv    # só os motores com "ekv" no nome
./tamanho/medir.sh                                   # espaço de programa em RISC-V
```

A medição de tamanho precisa de `rustup target add riscv32imc-unknown-none-elf`, `python3` e
`binutils`.

| Mídia simulada | O que o corte faz |
| --- | --- |
| flash | Deixa a gravação ou o apagamento pela metade |
| flash instável | Além disso, a região atingida pode ser lida de um jeito em um boot e de outro no seguinte |
| cartão | Grava fora de ordem o que não foi sincronizado e pode estragar um bloco inteiro |
| cartão que mente | Responde "sincronizado" sem ter gravado |

## Pastas

| Pasta | Conteúdo |
| --- | --- |
| `umbu/` | O banco: motor de arquivo, linguagem, terminal e DLL |
| `python/` | Módulo Python, importador de SQLite e testes |
| `pacote/` | Exemplos que vão no pacote para Windows |
| `sim/` | Mídia simulada, adaptadores dos motores e as provas |
| `tamanho/` | Programa mínimo para medir cada motor em ESP32-C3 |
| `terceiros/` | Cópia do ekv com correções e a diferença para o original |
| `docs/` | Visão, arquitetura e resultados |

## Licença

MIT ou Apache 2.0, à sua escolha. O conteúdo de `terceiros/` mantém a licença de origem.
