{{ config({'materialized': 'table', 'alias': 'billing'}) }}
select id, {{ function('half') }}(amount) as due
from {{ ref('stg_orders') }}
