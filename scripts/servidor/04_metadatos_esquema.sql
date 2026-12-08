-- Metadatos del esquema público del servidor central, en un solo JSON, para generar el esquema SQLite local:
--   psql ... -At -f 04_metadatos_esquema.sql > metadatos.json
--   python3 -I generar_esquema_sqlite.py metadatos.json ../../crates/docu_local/migraciones
-- Solo lectura.
with t as (select c.oid, c.relname from pg_class c join pg_namespace n on n.oid=c.relnamespace
           where n.nspname='public' and c.relkind='r')
select json_agg(json_build_object(
 'tabla', t.relname,
 'sync', exists(select 1 from pg_trigger g where g.tgrelid=t.oid and g.tgname like 'trg\_%\_sync'),
 'columnas', (select json_agg(json_build_object('nombre',a.attname,'tipo',format_type(a.atttypid,a.atttypmod),
                     'nulo',not a.attnotnull,'defecto',pg_get_expr(d.adbin,d.adrelid),'generada',a.attgenerated<>'') order by a.attnum)
              from pg_attribute a left join pg_attrdef d on d.adrelid=a.attrelid and d.adnum=a.attnum
              where a.attrelid=t.oid and a.attnum>0 and not a.attisdropped),
 'restricciones', (select json_agg(json_build_object('nombre',k.conname,'tipo',k.contype,'def',pg_get_constraintdef(k.oid)) order by k.conname)
                   from pg_constraint k where k.conrelid=t.oid),
 'indices', (select json_agg(json_build_object('nombre',i.relname,'def',pg_get_indexdef(x.indexrelid),'unico',x.indisunique,
                     'pk',x.indisprimary,'de_restriccion',exists(select 1 from pg_constraint k where k.conindid=x.indexrelid)) order by i.relname)
             from pg_index x join pg_class i on i.oid=x.indexrelid where x.indrelid=t.oid)
) order by t.relname) from t;
