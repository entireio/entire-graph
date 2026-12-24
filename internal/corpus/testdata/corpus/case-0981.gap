The routes in the Route::prefix('/api')->group block should all be prefixed,
and the sibling fixture with the same group correctly yields /api/late. Here,
after a closure route inside the group, show is bound to external:route:/late
instead of /api/late.
