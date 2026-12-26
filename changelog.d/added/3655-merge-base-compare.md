CI: every pull request is compared against its merge base on the fixture
corpus in all three profiles, and fails when a symbol or relation is removed
without being listed as intended (`mise run compare:merge-base` runs it
locally).
