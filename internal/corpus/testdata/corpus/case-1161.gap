A.repo is declared RepoA and B.repo is declared RepoB, but go() in A and B has
no CALLS edge to RepoA.save and RepoB.save respectively. Only the local-
variable case in L.go resolves, so declared-type field calls are missed here.
