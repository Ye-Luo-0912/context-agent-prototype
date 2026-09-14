# Real checker modularization and URL handling
Source: context-agent-prototype/scripts/doc_consistency.py.
Extract link validation; preserve unrelated checks and error formatting.
Resolve local URL paths without queries/fragments, decode percent escapes.
Skip absolute URI and //network references. Never fetch remote content.
13 immutable cases: 9 existing behaviors and 4 new URL cases.
The host provides python.pytest through verify.run.
