select {% raw %}'{{ ref("not_a_reference") }}'{% endraw %} as template, id from {{ ref("customers") }}
