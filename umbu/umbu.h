/* Umbu 0.1: interface em C. Textos em UTF-8. */
#ifndef UMBU_H
#define UMBU_H
#ifdef __cplusplus
extern "C" {
#endif

typedef struct Conexao umbu;

/* Abre ou cria o banco; ":memory:" fica só na memória. Em falha devolve NULL e
   põe em *erro um JSON {"erro", "tipo"}, que precisa de umbu_liberar. */
umbu *umbu_abrir(const char *caminho, char **erro);

/* Executa um comando. params: NULL, lista JSON (para ?) ou objeto JSON (para :nome).
   Devolve JSON: {"colunas", "linhas", "afetadas", "ultimo_id"} ou {"erro", "tipo"}. */
char *umbu_executar(umbu *banco, const char *sql, const char *params);

/* Executa vários comandos separados por ponto e vírgula. */
char *umbu_script(umbu *banco, const char *sql);

int umbu_em_transacao(umbu *banco);
void umbu_liberar(char *texto);
void umbu_fechar(umbu *banco);
const char *umbu_versao(void);

#ifdef __cplusplus
}
#endif
#endif
