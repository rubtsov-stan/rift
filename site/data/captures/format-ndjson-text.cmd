rift --format ndjson --text a.sql b.sql | jq -c 'select(.t == "hunk") | .lines[] | select(.op != "=")' | head -n 4 | cut -c1-110
