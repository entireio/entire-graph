Draft pull requests skip repository CI. Marking a pull request ready for
review starts the applicable checks on its current head. Returning it to
draft cancels superseded runs. Ready pull requests from this repository get
a separate diagnostic if a merge conflict prevents checks from starting.
