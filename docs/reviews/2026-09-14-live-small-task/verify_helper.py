"""Independent behavior checks outside the model-writable workspace."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
root = Path(sys.argv[1]).resolve()
spec = importlib.util.spec_from_file_location("delivered_links", root / "scripts/doc_links.py")
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)
checks = []


def check(label, actual, expected):
    assert actual == expected, (label, actual, expected)
    checks.append(label)


with tempfile.TemporaryDirectory() as directory:
    base = Path(directory)
    a, b = base / "a", base / "b"
    for workspace in (a, b):
        (workspace / "docs/sub").mkdir(parents=True)
        (workspace / "docs/sub/index.md").write_text(
            "[local](../space%20name.md?download=1#details)\n"
            "[missing](../absent.md?view=2#top)\n"
            "[external](custom+demo://host/missing.md)\n"
            "[network](//host/missing.md)\n", encoding="utf-8")
    (a / "docs/space name.md").write_text("exists", encoding="utf-8")
    expected_missing = "docs/sub/index.md: broken link -> ../absent.md?view=2"
    # The existing regex omits fragments in diagnostic targets. Queries must
    # stay in the same diagnostic target while being absent from disk lookup.
    violations = ["previous violation"]
    helper.check_markdown_links(str(a), ["docs/sub/index.md"], violations)
    check("nested encoded path with query; append into caller list",
          violations, ["previous violation", expected_missing])
    other = []
    helper.check_markdown_links(str(b), ["docs/sub/index.md"], other)
    check("a different root is honored independently", other, [
        "docs/sub/index.md: broken link -> ../space%20name.md?download=1",
        expected_missing,
    ])
    empty = []
    helper.check_markdown_links(str(a), [], empty)
    check("empty supplied path list", empty, [])
    missing = []
    helper.check_markdown_links(str(a), ["docs/absent-page.md"], missing)
    check("missing document diagnostic unchanged", missing,
          ["live document missing: docs/absent-page.md"])
print(json.dumps({"passed": len(checks), "checks": checks}))
