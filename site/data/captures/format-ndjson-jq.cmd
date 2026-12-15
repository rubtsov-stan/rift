jq -c 'select(.t == "hunk") | {line: .b.start, a_lines: .a.count, b_lines: .b.count}' changes.ndjson | head -n 3
