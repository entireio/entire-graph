select id, rank() over ({{ partition() }} order by id) as position
from {{ ref('customers') }}
{{ except() }}
select id, 1 from {{ ref('archive') }}
