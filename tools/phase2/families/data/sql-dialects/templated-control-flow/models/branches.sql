{% set columns = ["name", "city"] %}
{%- if var("archived", false) %}
select id, name from {{ ref("archive") }}
{% else %}
select id, name from {{ ref("customers") }}
{% endif %}
