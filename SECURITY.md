# Segurança

## Avisar sobre uma falha

Use "Report a vulnerability", na aba Security do repositório, para o aviso ficar privado. Diga a versão, como
repetir o problema e o que ele permite. Só a versão mais recente recebe correções.

## O que a senha protege

Com senha, todo o conteúdo do arquivo é cifrado: dados, nomes de tabelas e índices. Quem pega o arquivo ou uma
cópia dele, sem a senha, não lê nem altera o conteúdo sem ser percebido. Cada trecho também é preso ao lugar dele.

| Parte | Como é feito |
| --- | --- |
| Dados | XChaCha20-Poly1305, com número único sorteado a cada trecho |
| Senha | Argon2id, 64 MiB e 3 passadas |
| Chave do banco | Sorteada na criação; a senha só a protege |
| Implementação | Bibliotecas do projeto RustCrypto |

Este projeto **não passou por auditoria independente**. Não o use como única proteção de dados sensíveis.

## O que a senha não protege

- **Volta a uma cópia antiga.** Quem puder trocar o arquivo inteiro por uma versão anterior dele não é percebido.
  Cortar os últimos commits tem o mesmo efeito.
- **O que fica à vista:** tamanho do arquivo, número de commits e data de cada um.
- **O computador em uso.** Com o banco aberto, a chave e os dados estão na memória do programa.
- **Troca de senha.** Ela não regrava os dados. Se a senha antiga vazou junto com o arquivo, faça uma cópia com
  senha nova (`.copiar novo.umbu com-senha`): a cópia recebe outra chave.
- **Senha perdida.** Não há como recuperar o banco.

## Arquivos de outras pessoas

Sem senha, qualquer um pode editar o arquivo e refazer as somas de conferência. O Umbu confere limites, posições e
ordem do que lê, e a bateria de testes adultera arquivos de propósito. Ao abrir um arquivo de origem desconhecida,
use o modo só leitura e um limite de tempo.

Passe valores como parâmetros (`?`), nunca colados no texto do comando. Nenhum comando SQL lê ou grava outros arquivos.

## Conferir o pacote

O pacote para Windows é montado pelo GitHub a partir do código público e leva uma prova de origem:

```
gh attestation verify umbu.exe --repo charlesmmorais/umbu
```

Os programas não têm assinatura digital da Microsoft, e por isso o Windows pode mostrar o aviso do SmartScreen.
