{{ config(materialized="view") }}

select id, {{ cents_to_units("cents") }} as total
from {{ source("shop", "raw_orders") }}
