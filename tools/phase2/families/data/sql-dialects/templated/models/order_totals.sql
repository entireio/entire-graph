{{ config(materialized="table") }}

with payments as (
    select order_id, amount from {{ source("shop", "payments") }}
)

select orders.id, sum(payments.amount) as total
from {{ ref("orders") }} as orders
join payments on payments.order_id = orders.id
{% if is_incremental() %}
where orders.id > (select max(id) from {{ this }})
{% endif %}
group by orders.id
