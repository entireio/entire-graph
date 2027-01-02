CREATE TABLE daily_totals (day date, total integer);

INSERT INTO daily_totals
SELECT '{{ ds }}', count(*) FROM daily_totals
WHERE day >= '{{ macros.ds_add(ds, -7) }}' AND day < '{{ data_interval_end }}';

INSERT INTO {{ params.table }} SELECT day, total FROM daily_totals;
