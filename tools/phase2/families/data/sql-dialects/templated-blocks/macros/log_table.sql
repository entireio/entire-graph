{% materialization log_table, adapter="postgres" %}
    {%- set target_relation = this -%}
    {% call statement("main") %}
        create table {{ target_relation }} as {{ sql }}
    {% endcall %}
    {{ return({"relations": [target_relation]}) }}
{% endmaterialization %}
