-- Rode com:  umbu exemplo.umbu ".ler exemplo.sql"

CREATE TABLE sensor (id INT PRIMARY KEY, nome TEXT, config DOC);
CREATE TABLE motor (id INT PRIMARY KEY, nome TEXT);
CREATE EDGE alimenta FROM sensor TO motor (vazao REAL);

-- Uma transação com tabela, documento e grafo.
BEGIN;
INSERT INTO sensor VALUES (1, 'temperatura', {ativo: true, limite: 80, tags: ['forno', 'crítico']});
INSERT INTO sensor VALUES (2, 'pressão', {ativo: false, limite: 10});
INSERT INTO motor VALUES (7, 'bomba'), (8, 'exaustor');
INSERT EDGE alimenta FROM 1 TO 7 VALUES (2.5);
INSERT EDGE alimenta FROM 2 TO 8 VALUES (0.8);
COMMIT;

SELECT s.nome, s.config.limite AS limite, a.vazao, m.nome AS motor
FROM (s:sensor)-[a:alimenta]->(m:motor)
WHERE s.config.ativo = true;

UPDATE sensor SET config.limite = 95 WHERE id = 1;

-- Como estava antes da mudança (o commit 4 é o da transação acima).
SELECT nome, config.limite AS limite FROM sensor WHERE id = 1 AS OF COMMIT 4;
