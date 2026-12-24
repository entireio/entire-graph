Counter declares `public static $limit = 3;` and `const LIMIT = 5;`. Only
Counter.LIMIT is emitted as a symbol, and the static property $limit is
missing. check() reads Counter::$limit and max() reads Counter::LIMIT, but no
relations are emitted for either. Correct output would include a Counter.limit
variable symbol and the corresponding READS_FIELD edge from check, and an edge
from max to LIMIT.
