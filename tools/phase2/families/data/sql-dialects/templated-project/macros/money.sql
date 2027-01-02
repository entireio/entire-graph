{% macro cents_to_units(column) -%}
    {{ adapter.dispatch("cents_to_units", "shop")(column) }}
{%- endmacro %}

{% macro default__cents_to_units(column) %}
    ({{ column }} / 100)
{% endmacro %}
