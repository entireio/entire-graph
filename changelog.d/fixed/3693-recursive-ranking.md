Direct recursive calls no longer count toward the relation limit for
`query --ranking graph`. A self-call could previously cause ranking to
fall back to the original order.
