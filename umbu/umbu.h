/* Umbu 0.2: interface em C. Textos em UTF-8. */
#ifndef UMBU_H
#define UMBU_H
#ifdef __cplusplus
extern "C" {
#endif

typedef struct Conexao umbu;

/* Abre ou cria o banco; ":memory:" fica só na memória. Em falha devolve NULL e
   põe em *erro um JSON {"erro", "tipo"}, que precisa de umbu_liberar. */
umbu *umbu_abrir(const char *caminho, char **erro);

/* Igual, com opções em JSON: {"senha": "x", "so_leitura": true, "espera_ms": 5000,
   "limite_ms": 2000}. Todas são opcionais. */
umbu *umbu_abrir_com(const char *caminho, const char *opcoes, char **erro);

/* Executa um comando. params: NULL, lista JSON (para ?) ou objeto JSON (para :nome).
   Devolve JSON: {"colunas", "linhas", "afetadas", "ultimo_id"} ou {"erro", "tipo"}. */
char *umbu_executar(umbu *banco, const char *sql, const char *params);

/* Executa o mesmo comando para cada item de uma lista JSON de parâmetros.
   Fora de uma transação, ou valem todos ou nenhum. */
char *umbu_executar_varios(umbu *banco, const char *sql, const char *lista);

/* Executa vários comandos separados por ponto e vírgula. */
char *umbu_script(umbu *banco, const char *sql);

/* Cópia de segurança com o banco aberto. destino não pode existir. opcoes: NULL mantém
   a senha, {"senha": "x"} usa outra e {"senha": null} tira a senha da cópia. */
char *umbu_copiar(umbu *banco, const char *destino, const char *opcoes);

/* Troca a senha de um banco que já tem senha. */
char *umbu_trocar_senha(umbu *banco, const char *nova);

/* Cancela, de outra thread, o comando em curso. */
void umbu_cancelar(umbu *banco);

int umbu_em_transacao(umbu *banco);
void umbu_liberar(char *texto);
void umbu_fechar(umbu *banco);
const char *umbu_versao(void);

#ifdef __cplusplus
}
#endif
#endif
