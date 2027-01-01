"""Rode na pasta do pacote:  python exemplo.py"""
import umbu

db = umbu.connect(":memory:")
db.execute("CREATE TABLE pessoa (id INTEGER PRIMARY KEY, nome TEXT, dados DOC)")
db.execute("CREATE EDGE chefia FROM pessoa TO pessoa")
for nome, dados in [("Ana", {"cargo": "gerente"}), ("Bia", {"cargo": "analista"}), ("Caio", {"cargo": "técnico", "ramal": 210})]:
    db.execute("INSERT INTO pessoa (nome, dados) VALUES (?, ?)", (nome, dados))
db.execute("INSERT EDGE chefia FROM 1 TO 2")
db.execute("INSERT EDGE chefia FROM 2 TO 3")
db.commit()

print("Equipe da Ana, direta e indireta:")
for nome, cargo in db.execute("SELECT p.nome, p.dados.cargo FROM (c:pessoa)-[:chefia]->{1,5}(p:pessoa) WHERE c.nome = ?", ("Ana",)):
    print(" ", nome, "-", cargo)
