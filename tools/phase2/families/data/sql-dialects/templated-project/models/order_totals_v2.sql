select id, total, 'EUR' as currency from {{ ref("order_totals") }}
