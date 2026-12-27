CI compares pull requests ready for review against their merge base on the
fixture corpus in all three profiles. The check fails when a symbol or
relation is removed without being listed as intended
(`mise run compare:merge-base` runs it locally).
