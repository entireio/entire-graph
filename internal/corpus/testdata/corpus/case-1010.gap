Repo is declared 'class Repo(Base[int])' with Base imported, but no
EXTENDS/INHERITS edge Repo -> Base is emitted, and Repo.go's self.m() is not
linked to Base.m, while the plain-base case Ctl(Plain) works. A subscripted
generic base should still resolve to Base.

check: lacks EXTENDS Python:repo.py:class:Repo -> Python:base.py:class:Base
check: lacks INHERITS Python:repo.py:class:Repo -> Python:base.py:class:Base
