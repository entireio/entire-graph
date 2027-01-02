-- depends_on: {{ ref('stg_orders') }}
select * from {{ ref("order_totals", v=2) }} where currency = '{{ var("currency") }}'
