{% macro only_recent(column) %}
where {{ column }} > current_date
{% endmacro %}

{% macro wrapped() %}
    {{ caller() }}
{% endmacro %}

{% macro refresh() %}
    {% call wrapped() %}
        select count(*) from {{ ref("orders") }}
    {% endcall %}
    {{ return(none) }}
{% endmacro %}
