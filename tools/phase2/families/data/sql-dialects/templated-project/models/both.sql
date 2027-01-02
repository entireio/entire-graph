select order_id from {{ ref('stg_orders') }}
union all
select order_id from stg_orders
