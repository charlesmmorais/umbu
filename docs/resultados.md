# Resultados dos cortes de energia

Bateria completa de 1º de janeiro de 2027, em simulador. Nada foi testado em placa.

**Conclusão:** o ekv é o melhor candidato a motor do Umbu no ESP32, mas só com três correções.
A versão publicada perde dados ou deixa de abrir em alguns cortes. A cópia corrigida passou em todos os
cortes de flash comum. Ela ainda falha no modelo de flash instável, e não grava em cartão SD nem em
arquivo, porque foi feita só para flash.

## Motores candidatos

| Motor | Mídia | Cortes | Casos com defeito | Defeitos |
| --- | --- | ---: | ---: | --- |
| ekv 1.0.0 | flash | 68225 | 176 de 60892 | Perda: 40, NaoAbre: 136 |
| ekv 1.0.0 corrigido | flash | 149892 | 0 de 69892 | nenhum |
| ekv 1.0.0 corrigido | flash instável | 147839 | 692 de 69892 | Perda: 35, Mistura: 46, NaoAbre: 28, Instavel: 583 |
| sequential-storage 8.0.2, uma chave | flash | 92556 | 0 de 12556 | nenhum |
| sequential-storage 8.0.2, uma chave | flash instável | 54395 | 8197 de 12556 | Perda: 103, Mistura: 940, Instavel: 7154 |
| sequential-storage 8.0.2, várias chaves | flash | 9724 | 5147 de 8878 | Mistura: 5147 |

- **Perda:** voltou a um commit antigo. **Mistura:** conteúdo que nunca existiu. **NaoAbre:** o banco
  não abre. **Instavel:** dois boots seguidos mostram conteúdos diferentes.
- Cada linha soma cortes em todas as operações de uma carga curta e cortes aleatórios em cargas longas,
  parte deles durante a recuperação. Um caso para no primeiro defeito, por isso quem falha acumula menos cortes.
- O sequential-storage resiste bem, mas não oferece transação com várias chaves, e a documentação dele
  diz isso. O Umbu precisa dela para gravar uma aresta nos dois sentidos. A última linha mostra o efeito.
- A flash instável é um modelo pessimista criado aqui, mais duro do que o ekv e o sequential-storage
  prometem suportar. Falta medir em placa com que frequência isso acontece de verdade.

## Defeitos encontrados no ekv 1.0.0

| Defeito | Efeito do corte | Onde |
| --- | --- | --- |
| A página nova de metadados recebe o cabeçalho antes do conteúdo | O banco abre vazio ou não abre | `file.rs`, `Transaction::commit` |
| Um registro de commit gravado pela metade é tratado como corrupção | O banco nunca mais abre | `page.rs`, `ChunkIter::open_chunk` |
| A página nova de metadados pode ocupar uma página que o último commit ainda usa | O banco não abre | `alloc.rs` e `file.rs` |

A ordem do primeiro defeito continua igual no repositório do ekv em 1º de janeiro de 2027
(commit `48c0e35`). Os outros dois foram vistos só na versão 1.0.0. Nenhum foi comunicado aos autores ainda.

As correções estão em [`terceiros/ekv-cortes-de-energia.patch`](../terceiros/ekv-cortes-de-energia.patch).
A segunda depende do recurso `crc`. Ela tem um custo: se o último registro de commit se danificar depois
de confirmado, o banco volta ao commit anterior sem avisar. Na falta de páginas livres, a terceira cai no
comportamento original. Para reproduzir:

```sh
cargo run --release --example repetir -- 385 10    # perda
cargo run --release --example repetir -- 0 10      # não abre
cargo run --release --example repetir -- 1537 10   # não abre
```

## Motor de arquivo do Umbu 0.2

É o motor usado no computador. A mídia simulada guarda gravações em cache, grava fora de ordem e pode
estragar um bloco inteiro no corte. As duas últimas linhas precisam falhar.

| Motor | Mídia | Cortes | Casos com defeito | Defeitos |
| --- | --- | ---: | ---: | --- |
| umbu | disco | 92325 | 0 de 12226 | nenhum |
| umbu com senha | disco | 92323 | 0 de 12226 | nenhum |
| umbu sabotado: sem sincronizar | disco | 11200 | 11086 de 11110 | Perda: 7739, NaoAbre: 3347 |
| umbu | disco que mente | 3241 | 3178 de 3226 | Perda: 2317, NaoAbre: 861 |

Além dos cortes, 40 mil arquivos foram adulterados de propósito, com as somas de conferência refeitas
(`umbu/tests/seguranca.rs`). Nenhum derrubou nem prendeu o programa.

Um disco que confirma a gravação antes de fazê-la pode perder dados ou danificar o arquivo. Isso vale para qualquer banco.

## O simulador pega erros?

O motor de referência existe só para testar o simulador. Ele precisa passar inteiro e falhar quando uma
proteção é retirada.

| Motor | Mídia | Cortes | Casos com defeito | Defeitos |
| --- | --- | ---: | ---: | --- |
| referência | flash | 93956 | 0 de 11932 | nenhum |
| referência | flash instável | 93952 | 0 de 11932 | nenhum |
| referência | cartão | 92368 | 0 de 11848 | nenhum |
| referência sabotada: SemCrc | flash | 10400 | 156 de 2932 | Mistura: 156 |
| referência sabotada: SemEstabilizar | flash instável | 10737 | 22 de 2800 | Instavel: 22 |
| referência sabotada: SemSync | cartão | 1957 | 1900 de 1924 | Perda: 1806, NaoAbre: 1, Instavel: 93 |
| referência sabotada: SemBloco | cartão | 3428 | 1975 de 2836 | Perda: 1975 |
| referência | cartão que mente | 2894 | 2801 de 2848 | Perda: 2647, NaoAbre: 2, Instavel: 152 |

A bateria também reprovou a primeira versão do motor de referência: dois cortes seguidos deixavam
instáveis as duas cópias do cabeçalho. Agora cada abertura grava uma cópia em bloco novo.

## Espaço de programa em RISC-V (ESP32-C3)

| Motor | Programa | RAM fixa do banco |
| --- | ---: | ---: |
| ekv corrigido | 37.148 bytes | 1.504 bytes |
| sequential-storage, uma chave | 9.514 bytes | 12 bytes |

O orçamento do motor é de 50 KB. A medição usa `opt-level = "z"`, banco de até 1 MB e valores de até
256 bytes, já descontado um programa vazio. A RAM não inclui a pilha, que ainda precisa ser medida.

## O que isso muda no projeto

1. Testar o ekv corrigido em um ESP32 real, com cortes por transistor, e medir a pilha.
2. Propor as correções aos autores do ekv.
3. Decidir o que fazer com o `AS OF`: o ekv não guarda versões antigas.
4. Usar o motor de arquivo do Umbu 0.1 no Pleno, já que o ekv não atende arquivos nem cartões SD.
