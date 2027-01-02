{#- The source is declared in YAML only. {{ ref("not_a_reference") }} -#}
select order_id, amount from {{ source('shop', 'raw_payments') }}
