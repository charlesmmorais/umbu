# Umbu

Banco de dados embarcado com SQL, documentos e grafos em um só motor, do ESP32 ao desktop.

**Situação:** projeto em fase inicial. Ainda não há banco para usar. O que existe é o simulador
que vai julgar o motor de armazenamento.

- [Visão e arquitetura](docs/visao.md)
- [Resultados dos cortes de energia](docs/resultados.md)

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
| `sim/` | Mídia simulada, adaptadores dos motores e as provas |
| `tamanho/` | Programa mínimo para medir cada motor em ESP32-C3 |
| `terceiros/` | Cópia do ekv com correções e a diferença para o original |
| `docs/` | Visão, arquitetura e resultados |

## Licença

MIT ou Apache 2.0, à sua escolha. O conteúdo de `terceiros/` mantém a licença de origem.
