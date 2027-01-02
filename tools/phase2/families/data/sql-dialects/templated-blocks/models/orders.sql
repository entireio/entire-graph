select 1 as id, 5 as amount
from {{ source("shop", "orders") }}
{{ only_recent("day") }}
