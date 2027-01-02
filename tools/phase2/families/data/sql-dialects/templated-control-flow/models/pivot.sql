{%- set methods = ["card", "cash"] -%}
{% set newest %}
select max(id) from {{ ref("customers") }}
{% endset %}
select
    id,
    {% for method in methods %}
    sum(case when kind = '{{ method }}' then 1 else 0 end) as {{ method }}_count
    {%- if not loop.last %},{% endif %}
    {% endfor %}
from {{ ref("customers") }}
where name {% if target.type == "postgres" %} ilike {% else %} like {% endif %} 'a%'
  and id in {{ ids }}
  {{ extra_filter() }}
group by {{ dbt_utils.group_by(1) }}
limit {{ var("limit") }}
