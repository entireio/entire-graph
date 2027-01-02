{% if target.name == 'dev' %}
select order_id from {{ ref('plain') }} order by order_id limit 10
{% else %}
select order_id from shop.raw_orders
{% endif %}
