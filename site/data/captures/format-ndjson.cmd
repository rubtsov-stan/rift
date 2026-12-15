rift --format ndjson a.sql b.sql > changes.ndjson
head -n 3 changes.ndjson | cut -c1-150
tail -n 1 changes.ndjson
