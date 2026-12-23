-- Objetos de public y revision_history con su definición y su comentario (NULL si no tiene), en un solo JSON:
--   psql ... -At -f objetos_comentarios.sql > objetos.json
--   python3 -I generar_comentarios.py objetos.json
-- Solo lectura. No incluye las restricciones NOT NULL ni las funciones de extensiones.
with ns as (select oid,nspname from pg_namespace where nspname in('public','revision_history')),
o as (
 select 'SCHEMA' tipo, nspname::text esq, null::text tabla, nspname::text nombre, null::text def, obj_description(oid,'pg_namespace') com from ns
 union all select case c.relkind when 'S' then 'SEQUENCE' when 'v' then 'VIEW' when 'm' then 'MATVIEW' else 'TABLE' end, n.nspname,c.relname::text,c.relname,null,obj_description(c.oid,'pg_class') from pg_class c join ns n on n.oid=c.relnamespace where c.relkind in('r','S','v','m','p')
 union all select 'COLUMN',n.nspname,c.relname,a.attname,format_type(a.atttypid,a.atttypmod)||case when a.attnotnull then ' not null' else '' end||coalesce(' default '||pg_get_expr(d.adbin,d.adrelid),''),col_description(c.oid,a.attnum) from pg_attribute a join pg_class c on c.oid=a.attrelid join ns n on n.oid=c.relnamespace left join pg_attrdef d on d.adrelid=c.oid and d.adnum=a.attnum where c.relkind in('r','v','m','p') and a.attnum>0 and not a.attisdropped
 union all select 'CONSTRAINT',n.nspname,c.relname,k.conname,pg_get_constraintdef(k.oid),obj_description(k.oid,'pg_constraint') from pg_constraint k join pg_class c on c.oid=k.conrelid join ns n on n.oid=c.relnamespace where k.contype<>'n'
 union all select 'INDEX',n.nspname,t.relname,i.relname,pg_get_indexdef(i.oid),obj_description(i.oid,'pg_class') from pg_index x join pg_class i on i.oid=x.indexrelid join pg_class t on t.oid=x.indrelid join ns n on n.oid=t.relnamespace
 union all select 'TRIGGER',n.nspname,c.relname,g.tgname,pg_get_triggerdef(g.oid),obj_description(g.oid,'pg_trigger') from pg_trigger g join pg_class c on c.oid=g.tgrelid join ns n on n.oid=c.relnamespace where not g.tgisinternal
 union all select 'FUNCTION',n.nspname,null,p.proname||'('||pg_get_function_identity_arguments(p.oid)||')',p.prosrc,obj_description(p.oid,'pg_proc') from pg_proc p join ns n on n.oid=p.pronamespace where not exists(select 1 from pg_depend d where d.objid=p.oid and d.deptype='e')
)
select json_agg(o order by esq,tipo,tabla,nombre) from o;
