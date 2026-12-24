`require_once __DIR__ . '/lib/db.php'` yields IMPORTS file:index.php ->
external:import:__DIR__ . (a garbled external endpoint) instead of
file:lib/db.php, and `include 'lib/helpers.php'` yields an external import
even though lib/helpers.php is in the fixture. Correct output would resolve
both to file:lib/db.php and file:lib/helpers.php.

check: shows IMPORTS file:index.php -> external:import:__DIR__ .
check: lacks IMPORTS file:index.php -> file:lib/db.php
check: lacks IMPORTS file:index.php -> file:lib/helpers.php
