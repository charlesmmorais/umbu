# Umbu: visão e arquitetura, versão 0.2

1º de janeiro de 2027 · Charles Morais Magalhães

## Visão

Umbu é um banco de dados embarcado que guarda tabelas, documentos e grafos em um só motor, do microcontrolador ao desktop. Ele roda dentro do programa, sem servidor, e foi pensado para sofrer cortes de energia a qualquer instante sem perder dados já confirmados, desde que a mídia respeite a sincronização.

O nome vem do fruto do umbuzeiro, árvore da Caatinga que guarda água nas raízes para atravessar a seca.

**Para quem:** quem grava dados em aparelhos pequenos e precisa ler os mesmos dados no celular ou no computador.

**Três promessas**

- **Um motor, três modelos.** Uma única transação altera uma linha, um documento e uma aresta.
- **Queda de energia é caso normal.** Ao religar, o banco volta ao último commit íntegro e avisa se detectar perda.
- **O chip leva só o necessário.** A consulta é compilada no PC; o microcontrolador carrega apenas o executor.

**O que o Umbu não é:** um servidor, um banco analítico ou um substituto do SQLite no desktop.

## Posicionamento

O diferencial do Umbu é reunir SQL, documentos e grafos em um motor que cabe em um microcontrolador. Resistir a quedas de energia é obrigação, não diferencial: outros bancos para chips já cuidam disso.

No desktop, o SQLite ocupa menos de 1 MB e é a escolha segura. No ESP32 ele também roda, mas o porte mais novo que encontramos soma 368 KB na versão mínima e recomenda placas de 8 MB ou mais. O alvo do Umbu são as placas de 4 MB.

| Opção | Modelos | SQL | Tamanho ou RAM | Limite para este uso |
| --- | --- | --- | --- | --- |
| [SQLite](https://sqlite.org/footprint.html) | Tabelas; documentos via JSON; grafos só com consultas recursivas | Sim | 590 a 750 KB | Grande para placas de 4 MB |
| [esp\_sqlite3](https://components.espressif.com/components/chunlinboss/esp_sqlite3) | Os do SQLite | Sim | 368 a 587 KB | Recomenda 8 MB de flash ou mais |
| [loxdb](https://github.com/Vanderhell/loxdb) | Chave e valor, séries temporais e tabelas | Não | RAM a partir de 8 KB | Um índice por tabela; sem grafos |
| [EmbedDB](https://github.com/ubco-db/EmbedDB) | Chave e valor, séries temporais e tabelas | Por conversor | RAM a partir de 4 KB | Voltado a séries temporais; não cita grafos |
| [Sqlite µLogger](https://github.com/siara-cc/sqlite_micro_logger_arduino) | Uma tabela por banco | Não | RAM a partir de 2 KB | Não altera registros |
| [bkndb](https://docs.rs/crate/bkndb/0.3.0) | Tabelas, grafos, vetores e busca textual | Sim | Não informado | Não cita microcontroladores |
| **Umbu (meta)** | Tabelas, documentos e grafos | Sim, compilado fora do chip | Até 150 KB; 32 KB de RAM | Ainda não existe |

Tamanhos da biblioteca compilada, consultados em 1º de janeiro de 2027. Os do SQLite são de 2023. O loxdb é o concorrente mais próximo e já foi verificado em um ESP32-S3.

**Ponto de desistência:** se o perfil Micro passar de uns 250 KB, a vantagem sobre o SQLite reduzido fica pequena. Nesse caso, o caminho mais sensato é criar só a linguagem, em cima do SQLite.

## Plataformas

Um núcleo em Rust atende o Micro e o Pleno. O Nano é um gravador separado, em C, porque um Arduino Uno tem só 2 KB de RAM e não comporta consultas.

| Perfil | Onde roda | O que inclui | Como usa |
| --- | --- | --- | --- |
| Nano | Arduino com menos de 64 KB de RAM (Uno, Mega, Zero) | Gravador em C, com formato próprio e verificação de erro | Grava em cartão SD ou flash externa; o Pleno importa |
| Micro | ESP32, Raspberry Pi Pico e Arduino com 64 KB de RAM ou mais | Motor completo e executor de consultas prontas | Biblioteca para Rust e C/C++ |
| Pleno | Raspberry Pi, Android, iOS, Linux, FreeBSD, Windows e macOS | Tudo, com o compilador da linguagem e o terminal | Biblioteca e programa de linha de comando |

**Mesmo formato no Micro e no Pleno.** A ordem de bytes é igual em qualquer processador. No ESP32, a partição é copiada pela USB e abre no computador sem conversão. O caminho inverso vale quando o banco respeita os limites do Micro, gravados no cabeçalho.

**Processadores do ESP32.** O C3 é RISC-V e compila com o Rust oficial. O ESP32 original e o S3 usam Xtensa e dependem do Rust adaptado pela Espressif. As metas serão medidas nos dois tipos.

### O que cada plataforma fornece

O núcleo compila sem biblioteca padrão e sem alocação dinâmica. Ele pede à plataforma:

- **Dados da mídia:** tamanho total, bloco de gravação e bloco de apagamento.
- **Operações:** ler, gravar, apagar e sincronizar. No macOS, sincronizar exige o comando que força a gravação no disco.
- **Trava:** impede dois programas de escrever no mesmo banco. No Micro, basta uma trava entre tarefas.
- **Relógio, opcional:** sem ele, os commits têm número, mas não data.

## Arquitetura

O Umbu tem seis camadas, e cada uma só conversa com a vizinha de baixo. Os três modelos de dados se encontram em uma única árvore ordenada.

| Camada | O que faz | Pleno | Micro | Nano |
| --- | --- | :-: | :-: | :-: |
| Linguagem | Traduz SQL, ponto e seta para bytecode | sim | | |
| Executor | Roda o bytecode com memória fixa | sim | sim | |
| Modelo | Transforma linhas, documentos e arestas em chaves | sim | sim | |
| Árvore ordenada | Uma só para os três modelos, com commits e histórico | sim | sim | |
| Log | Só acrescenta dados, com verificação de erro | sim | sim | em C |
| Mídia | Memória flash, cartão SD ou arquivo do sistema | sim | sim | em C |

No Micro, a camada de linguagem fica no PC: ela gera o bytecode, que segue para o chip junto com o programa. O Nano tem versões próprias, em C, das duas camadas de baixo.

## Modelo de dados

Tudo vira um par chave e valor, guardado em ordem na mesma árvore. O primeiro byte da chave diz o que ela guarda.

| Conteúdo | Chave | Valor |
| --- | --- | --- |
| Catálogo | `0 / nome` | Definição da tabela, aresta ou índice |
| Linha ou documento | `1 / tabela / id` | Campos em formato binário compacto |
| Aresta de saída | `2 / tipo / origem / destino / nº` | Propriedades da aresta |
| Aresta de entrada | `3 / tipo / destino / origem / nº` | Vazio |
| Índice, inclusive de campo em documento | `4 / índice / valor / id` | Vazio |
| Parte de valor grande | `5 / tabela / id / campo / parte` | Pedaço do texto ou binário |

As partes da chave são codificadas para que a ordem dos bytes seja a ordem dos valores, com números negativos e textos de qualquer tamanho.

**Documento é um tipo de coluna.** Uma tabela pode ter colunas fixas e uma coluna `DOC` livre. Uma coleção NoSQL é só uma tabela com `id` e `DOC`.

**Aresta liga duas linhas.** Ela é gravada nos dois sentidos, na mesma transação. Achar os vizinhos de um nó é ler um trecho contínuo da árvore, sem junção de tabelas.

**Custo dessa escolha:** cada aresta ocupa duas entradas, e mudar um campo regrava a linha inteira. Para linhas de centenas de bytes, típicas de sensores, é um preço aceitável.

## Linguagem

A linguagem é SQL com três acréscimos: ponto para entrar em documentos, seta para seguir arestas e `AS OF` para consultar o passado. As setas seguem a notação de GQL e Cypher, em que o tipo vem depois de dois-pontos.

```sql
CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT, config DOC);
CREATE TABLE motor (id INT PRIMARY KEY, nome TEXT);
CREATE EDGE alimenta FROM sensor TO motor (vazao REAL);
CREATE INDEX sensor_ativo ON sensor (config.ativo);

BEGIN;
INSERT INTO sensor VALUES (1, 'temperatura', {ativo: true, limite: 80});
INSERT INTO motor VALUES (7, 'bomba');
INSERT EDGE alimenta FROM 1 TO 7 VALUES (2.5);
COMMIT;

SELECT s.nome, s.config.limite, a.vazao, m.nome
FROM (s:sensor)-[a:alimenta]->(m:motor)
WHERE s.config.ativo = true
AS OF COMMIT 1842;
```

### Regras de significado

- **Campo ausente:** um campo que não existe no documento vale `NULL`.
- **Caminhos:** `-[:alimenta]->{1,3}` segue de um a três saltos. O máximo é obrigatório, e uma aresta não se repete no mesmo caminho.
- **Arestas iguais:** duas linhas podem ter várias arestas do mesmo tipo, cada uma com seu número.
- **Apagar linha com arestas:** a operação é recusada. `DETACH DELETE` apaga a linha e as arestas juntas.
- **Passado:** `AS OF COMMIT` usa o número do commit e sempre funciona. `AS OF TIMESTAMP`, em UTC, exige aparelho com a hora acertada.

### Da consulta ao bytecode

1. O compilador lê a consulta, confere nomes e tipos e escolhe os índices.
2. Ele gera um bytecode curto, com limite fixo de memória e de passos.
3. O bytecode leva a assinatura só das tabelas que usa. Mudar outra tabela não invalida a consulta.
4. O executor confere cada instrução antes de rodar e para quando atinge o limite.

No Micro, uma consulta nova precisa vir do PC ou do celular.

### O que o Micro recusa

O compilador recusa, com uma mensagem clara, o que não cabe em memória fixa. Ordenar 10 mil linhas de 20 bytes, por exemplo, exigiria 200 KB.

| Operação | Pleno | Micro |
| --- | --- | --- |
| Ordenar | Livre | Pela ordem de um índice ou com `LIMIT` pequeno |
| Agrupar | Livre | Só pela ordem de um índice |
| Somar, contar, mínimo e máximo | Livre | Livre |
| Juntar tabelas | Livre | Com índice na tabela interna |
| Caminhos de vários saltos | Com máximo | Com máximo e limite de passos |

### Fora da versão 1

Ficam de fora gatilhos, visões, funções de janela e subconsultas correlacionadas.

## Armazenamento e recuperação

O banco acrescenta toda mudança ao fim, e só um registro de commit válido a torna visível. A garantia vale em mídia que respeita a sincronização; nas outras, o banco detecta o dano e avisa.

### Unidade de gravação

Cada mídia informa o menor bloco que um corte de energia pode estragar: 512 bytes em cartões SD, por exemplo. Nenhum bloco mistura dois commits, e o registro de commit nunca divide bloco com os dados. O SQLite usa [proteção parecida](https://sqlite.org/psow.html) quando não confia na mídia.

### Como um commit acontece

| Passo | O que é gravado | Se a energia cair aqui |
| --- | --- | --- |
| 1 | Novas cópias dos nós alterados, completadas até o fim do bloco | Vale o commit anterior |
| 2 | Sincronização da mídia | Vale o commit anterior |
| 3 | Duas cópias do registro de commit, em blocos separados | Vale o novo se uma cópia saiu inteira; senão, o anterior |
| 4 | Sincronização da mídia | Vale o novo ou o anterior, sempre íntegro |
| 5 | Confirmação ao programa | Vale o novo commit |

### Como o banco abre

1. Escolhe a área com a maior geração e cabeçalho válido.
2. Procura, do fim para o começo, o último registro de commit válido.
3. Confere os nós daquela transação contra o resumo guardado no commit. Se não baterem, recua um commit e avisa o programa.
4. Grava um novo commit com a mesma raiz e só então libera o uso. Isso protege contra um registro gravado pela metade, que poderia ser lido em um boot e falhar no seguinte.

**Avisos de perda.** Se só uma cópia do commit estiver danificada, o banco continua e avisa. Se houver sinais de um commit mais novo que não pôde ser lido, ele informa que houve perda. Resta um limite: duas cópias danificadas do último commit são iguais a um commit incompleto.

### Compactação

Quando falta espaço, os dados vivos são copiados para a outra área. O cabeçalho dela é gravado por último e faz a troca em um único registro. Uma compactação interrompida recomeça sempre pelo apagamento.

- **Um só arquivo:** no Pleno, as duas áreas ficam no mesmo arquivo e podem crescer. Assim não há troca de arquivos, que varia entre Windows, macOS e Linux.
- **Reserva:** uma parte do espaço fica guardada para que `DELETE` e a compactação funcionem com o banco cheio.
- **Pausa:** apagar 512 KB de flash pode levar alguns segundos. O motor apaga a área livre aos poucos, quando a próxima compactação se aproxima.

### Acesso simultâneo

Há um escritor por vez e vários leitores, cada um com uma versão fixa do banco. Um leitor sobrevive a uma compactação, porque a área antiga só é apagada quando a seguinte se aproxima. Se demorar além disso, recebe o erro “versão expirada” e recomeça.

### Histórico e desgaste da flash

No Micro, o histórico é curto: horas, não dias. A estimativa supõe partição de 1 MB em duas áreas, 2 KB por commit pequeno e 100 mil apagamentos por setor, valor típico que ainda será confirmado na placa.

| Dados vivos | Histórico, 1 commit/min | Vida da flash, 1 commit/min | Vida da flash, 1 commit/s |
| --- | --- | --- | --- |
| 128 KB | 3,2 horas | 73 anos | 1,2 ano |
| 256 KB | 2,1 horas | 49 anos | 10 meses |
| 448 KB | 32 minutos | 12 anos | 2 meses |

A regra de uso é agrupar leituras em um commit e manter a partição com folga.

## Formato e interface

O formato tem três tipos de registro, todos com a marca do tipo no início de cada célula de 32 bytes. Assim, dados do usuário não podem se passar por um commit.

| Registro | Campos principais |
| --- | --- |
| Cabeçalho da área | Versão do formato, identificação do banco, geração, bloco de gravação, tamanho do nó, limites do Micro |
| Nó da árvore | Número do commit, tipo (folha ou ramo), tamanho, entradas em ordem, CRC-32C |
| Commit | Número, raiz, commit anterior, data opcional, resumo dos nós da transação, CRC-32C |

O tamanho do nó é definido na criação: 512 bytes por padrão no Micro e 4 KB no Pleno. Um banco feito no Pleno para ir ao chip deve ser criado com nós de 512 bytes.

**Interface do motor:** abrir, iniciar transação, gravar, apagar, confirmar, desfazer, ler por chave, percorrer um intervalo e compactar.

**Erros e avisos que o programa trata:** banco cheio, dado corrompido, perda detectada, versão expirada, esquema diferente, limite de passos e falha da mídia.

**Mudança de esquema:** acrescentar uma coluna não regrava as linhas; as antigas devolvem `NULL`. Remover ou mudar o tipo exige cópia da tabela e fica restrito ao Pleno na versão 1.

## Segurança

A versão 1 detecta dados corrompidos, mas não protege contra quem tem o aparelho na mão. A cifragem vem na versão seguinte, e o formato já reserva espaço para ela.

- **Erro acidental:** cada nó tem verificação própria, conferida em toda leitura. Um dado danificado gera erro; nunca é devolvido como se fosse bom.
- **Arquivo ou bytecode malicioso:** tamanhos, profundidade e ponteiros são conferidos antes do uso. Abrir um arquivo estranho não pode travar o aparelho.
- **Leitura por terceiros:** cifragem autenticada por nó, com a chave fora do banco, no cofre do aparelho quando houver.
- **Volta a uma cópia antiga:** só se detecta com um contador seguro no hardware. Fica registrado como limite conhecido.

## Metas e provas

O critério que decide o projeto é não perder nenhuma transação confirmada nos cortes testados, em mídia que respeita a sincronização. Os números são metas; nenhum foi medido ainda.

| Medida | Meta da versão 1 | Como medir |
| --- | --- | --- |
| Transações confirmadas perdidas | Zero nos testes | Simulador e cortes reais |
| Perdas sem aviso em mídia com defeito | Só no limite conhecido das duas cópias danificadas | Simulador com mídia que mente |
| Espaço no programa, perfil Micro | Até 150 KB | Biblioteca compilada para ESP32-C3 e S3 |
| RAM, perfil Micro | Até 32 KB, com a pilha | Medição na placa |
| Abertura de um banco de 1 MB | Até 1 segundo | Medição na placa |
| Mesmo arquivo no Micro e no Pleno | Leitura idêntica | Arquivos de referência nos testes |

Orçamento dos 150 KB: 50 para o motor, 30 para o modelo de dados, 50 para o executor e 20 de folga.

### Teste de queda de energia

1. **Corte em todo ponto.** O simulador interrompe cada gravação, sincronização e apagamento de uma carga curta, um por um.
2. **Corte aleatório.** Mais 100 mil cortes em cargas longas, com gravações parciais e fora de ordem.
3. **Corte durante a recuperação.** A energia cai de novo enquanto o banco abre ou compacta.
4. **Mídia ruim.** O simulador estraga o bloco inteiro, devolve leituras instáveis e ignora a sincronização.
5. **Comparação com um modelo.** Após cada corte, o conteúdo precisa ser igual ao do último commit confirmado ou ao do commit em andamento. Em mídia que mente, o banco precisa avisar.
6. **Teste do próprio teste.** Uma versão sabotada, sem sincronização, precisa ser reprovada. Se passar, o simulador não serve.
7. **Corte real.** Um transistor desliga um ESP32 mil vezes, em instantes aleatórios. Zero falhas em mil indica taxa de falha abaixo de 0,3%, com 95% de confiança; por isso o simulador continua sendo a prova principal.

## Roteiro

O motor vem antes da linguagem, e cada etapa só começa quando a anterior cumpre seu critério de saída.

1. **Motor.** Formato de bytes, árvore, commit, recuperação e compactação. *Sai quando* passa em todos os cortes simulados, a versão sabotada é reprovada e o motor cabe em 50 KB.
2. **ESP32 real.** Biblioteca para C/C++ e exemplo com sensor. *Sai quando* resiste a mil cortes reais e usa até 32 KB de RAM.
3. **Três modelos.** Linhas, documentos, arestas, índices e `AS OF`, ainda por funções. *Sai quando* uma transação mista sobrevive aos cortes e o total fica em até 80 KB.
4. **Linguagem.** Compilador, bytecode, executor e terminal. *Sai quando* a consulta deste documento dá o mesmo resultado no PC e no ESP32 e o total fica em até 150 KB. Acima de 250 KB, vale o ponto de desistência.
5. **Todas as plataformas.** Android, iOS, Linux, FreeBSD, Windows e macOS, além do gravador Nano. *Sai quando* o mesmo arquivo abre em todas e o Pleno importa o do Nano.
6. **Versão 1.** Formato de arquivo congelado e documentação. *Sai quando* um aplicativo de verdade usa o Umbu por três meses.

## Riscos

O maior risco é de escopo: um banco, uma linguagem e oito plataformas são muito para um projeto pessoal.

| Risco | Resposta |
| --- | --- |
| Escopo grande demais | Parar na etapa 2 já entrega algo útil: um motor de gravação confiável para ESP32 |
| Meta de 150 KB não se confirma | Medir o tamanho desde a etapa 1, a cada mudança |
| Mídia que mente sobre a gravação, como cartões SD baratos | Conferir os nós ao abrir, avisar sobre perda e listar as mídias testadas |
| Formato muda e quebra bancos antigos | Número de versão no cabeçalho; formato congelado só na versão 1 |
| Ninguém confia em banco novo | Publicar o simulador e os resultados junto com o código |

## Decisões em aberto

| Decisão | Recomendação | Motivo |
| --- | --- | --- |
| Primeira placa | ESP32-C3, com medição também no S3 | O C3 compila com o Rust oficial; o S3 mostra o custo no Xtensa |
| Motor próprio ou pronto | Comparar com os motores em Rust ekv e sequential-storage na etapa 1 | Se um deles cumprir os testes, sobra tempo para a linguagem |
| Relação com o Ampulheta | Umbu como motor de armazenamento dele | Evita manter dois motores; o Ampulheta cuida de réplica e recuperação geográfica |
| Norma GQL | Conferir a sintaxe das setas antes da etapa 4 | A notação deste documento ainda não foi comparada com a norma |
| Licença | MIT ou Apache 2.0 | Facilita o uso dentro de produtos |
| Marca | Pesquisar no INPI antes de divulgar | O nome está livre no crates.io, no npm e no PyPI; a pesquisa de marca não foi feita |
