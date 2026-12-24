CachedRepo.h does $x->helper() on an untyped variable, a method call, yet it
resolves to the free function helper with CALLS ... exact 0.92. A method call
cannot target a plain function, so this edge should not exist.

check: shows CALLS PHP:a.php:method:CachedRepo.h -> PHP:a.php:function:helper
