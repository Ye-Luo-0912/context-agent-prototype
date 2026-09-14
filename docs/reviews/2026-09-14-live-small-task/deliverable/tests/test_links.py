import importlib.util
import sys
from pathlib import Path
import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
spec = importlib.util.spec_from_file_location("doc_consistency", ROOT / "scripts/doc_consistency.py")
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)

@pytest.mark.parametrize("domain", ["existing", "missing", "missing_document", "external", "encoded", "fragment", "nested", "unicode", "mixed"])
def test_link_domain(domain, tmp_path):
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs/sub").mkdir()
    for name in ["exists.md", "space name.md", "中文.md"]:
        (tmp_path / "docs" / name).write_text("ok", encoding="utf-8")
    page = "docs/index.md"
    body, expected = {
        "existing": ("[ok](exists.md)", []),
        "missing": ("[bad](absent.md)", ["docs/index.md: broken link -> absent.md"]),
        "missing_document": ("", ["live document missing: docs/index.md"]),
        "external": ("[a](https://example.test/a) [b](http://example.test) [c](mailto:test@example.test)", []),
        "encoded": ("[ok](space%20name.md)", []),
        "fragment": ("[ok](exists.md#section) [local](#section)", []),
        "nested": ("[ok](../exists.md)", []),
        "unicode": ("[ok](中文.md)", []),
        "mixed": ("[ok](exists.md) [bad](missing.md) [web](https://example.test)", ["docs/index.md: broken link -> missing.md"]),
    }[domain]
    if domain == "nested":
        page = "docs/sub/index.md"
    if domain != "missing_document":
        (tmp_path / page).write_text(body, encoding="utf-8")
    checker.ROOT = str(tmp_path)
    checker.LIVE_DOCS = [page]
    actual = []
    checker.check_links(actual)
    assert actual == expected


@pytest.mark.parametrize("target", [
    "exists.md?download=1",
    "space%20name.md?view=1#details",
    "ftp://example.invalid/archive/file.md",
    "//example.invalid/docs/index.md",
])
def test_url_target_resolution(target, tmp_path):
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs/exists.md").write_text("ok", encoding="utf-8")
    (tmp_path / "docs/space name.md").write_text("ok", encoding="utf-8")
    (tmp_path / "docs/index.md").write_text(f"[target]({target})", encoding="utf-8")
    checker.ROOT = str(tmp_path)
    checker.LIVE_DOCS = ["docs/index.md"]
    violations = []
    checker.check_links(violations)
    assert violations == []
