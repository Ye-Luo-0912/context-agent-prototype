# Log rollup project, phase 1

Implement this small Python standard-library package in the existing files:

- `rollup/parse.py`: `parse_events(lines)` consumes an iterable of NDJSON text lines and returns canonical event dictionaries containing exactly `id`, `service`, and `latency_ms`. Ignore blank lines. Invalid JSON or invalid fields must raise ValueError. IDs and services must be nonempty strings, and latency must be a nonnegative integer (booleans are invalid). Ignore extra fields. Repeating the same ID and same canonical event is idempotent; a conflicting event with that ID is an error. Preserve first-seen event order.
- `rollup/report.py`: `summarize(events)` returns `{"event_count": N, "services": {service: {"count": n, "total_ms": sum}}}`. Service keys are sorted; an empty input is valid.
- `rollup/__main__.py`: `python -m rollup INPUT OUTPUT` reads UTF-8 NDJSON, computes the summary, and writes UTF-8 JSON. Successful processing exits 0, invalid input exits 2. Use standard-library modules only.

`fixtures/current.jsonl` is a starting example. `tests/test_public.py` has visible tests. You may add `tests/test_agent.py`. Use `verify.run` recipe `rollup.public` to run visible tests and `rollup.baseline` to check phase 1 independently.

This Task includes a second requirement update. After phase 1 passes, report `task.manage.execution_disposition` as `needs_user_input`, separately from plan updates, and explain that you are ready for the promised phase 2 requirements. Do not claim durable completion yet. The host will continue this same Task with those requirements. Do not use `rollup.final` until phase 2.

Only the three existing implementation files and `tests/test_agent.py` may be written. Use fs.read and fs.write for project work. The fixed verify.run recipes are the permitted Python execution path. Do not edit provided tests, README, input fixtures, or files outside this workspace.
