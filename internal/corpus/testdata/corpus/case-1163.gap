A.go calls this.repo.save() with repo: RepoA, and B.go calls this.repo.find()
with repo: RepoB, but no CALLS edges to RepoA.save or RepoB.find are emitted.
These calls are fully determined by the field types and should resolve, as the
differently named field case does.
