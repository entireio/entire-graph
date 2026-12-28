`neighbors` and `impact` find calls written after a spread operator, such
as `{ ...helper(id) }`, `[...list(id)]` and `run(...args(id))`. They were
read as member calls and left out.
