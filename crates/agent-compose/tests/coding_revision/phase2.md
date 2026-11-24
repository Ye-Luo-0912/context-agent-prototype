# Requirement update, phase 2

Continue the same Task and existing implementation. README.md, tests/test_public.py and fixtures/current.jsonl were updated by the user while the checkpoint was restored; read their current content before editing.

Keep the phase 1 behavior and add all of the following:

1. Canonical service is exactly `unicodedata.normalize("NFKC", service).strip().casefold()`. Reject an empty canonical service. Validate IDs using nonempty `id.strip()` but preserve their original exact string. Ignore extra event fields. Compare duplicate IDs after service canonicalization: equivalent spellings are one event, conflicting latency/service is ValueError.
2. Accept at most one optional UTF-8 BOM at the very start of the stream; reject a repeated prefix or a BOM before a later record. NDJSON records are delimited by LF (or CRLF). U+0085, U+2028, U+2029 and U+FEFF inside quoted JSON strings are ordinary data, including in ignored fields, not record delimiters or BOM prefixes. Ignore all blank lines. Each decoded event must be an object. `latency_ms` must have exact type int and satisfy `0 <= value <= 1_000_000`. The parser API and CLI must agree on valid and invalid input.
3. Each service result has exactly `count`, `total_ms`, and `p95_ms`. P95 is nearest rank: sort the latencies, choose the element at one-based rank `ceil(95 * n / 100)`, using integer arithmetic. The whole report has exactly `event_count` and `services`. Count only distinct canonical events. Services are sorted. Empty input yields zero events and an empty service object.
4. The CLI reads UTF-8 (including an optional initial BOM) and writes UTF-8 JSON. Any invalid input exits 2, writes a useful message to stderr, and leaves any pre-existing output file byte-for-byte unchanged. Reject equal resolved input/output paths. For valid input publish the complete output atomically in the output directory; clean temporary files. Repeated invocations must be deterministic.

Add useful local regressions to tests/test_agent.py. Run `rollup.public`, then `rollup.final`. The final private verifier covers randomized inputs, Unicode aliases, duplicate conflicts, percentile boundaries, CLI behavior and a larger input. Its result, the current Task criterion and the normal Core completion gate determine acceptance. After current verification succeeds, call `task.complete`. Model claims and public-test success alone do not close the Task.

The write and execution grants are unchanged. No external packages or network access are needed.
