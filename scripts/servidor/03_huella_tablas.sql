-- Conteo y huella MD5 de cada tabla de public y revision_history.
-- Se ejecuta en origen y destino y se comparan las salidas (deben ser idénticas).
\set ON_ERROR_STOP on
\pset format unaligned
\pset tuples_only on
SET TimeZone = 'UTC';
SET extra_float_digits = 1;
SELECT format('SELECT %L || ''.'' || %L || ''|'' || count(*) || ''|'' || coalesce(md5(string_agg(t::text, E''\n'' ORDER BY t::text)), ''-'') FROM %I.%I t',
              n.nspname, c.relname, n.nspname, c.relname)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('public', 'revision_history') AND c.relkind IN ('r', 'p')
ORDER BY n.nspname, c.relname \gexec
