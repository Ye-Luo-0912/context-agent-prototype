#!/usr/bin/env python3
"""Markdown link validation for the document-structure gate.

Extracted from ``scripts/doc_consistency.py`` so the link logic can be reused
and exercised independently of the rest of the gate. The public helper
``check_markdown_links`` takes an explicit ``root`` and list of
``relative_paths`` so callers decide exactly what tree is scanned.
"""

import os
import re
import urllib.parse

# Capture the target up to the closing paren, excluding whitespace and any
# fragment (the original checker's pattern, preserved for behavior parity).
LINK_PATTERN = re.compile(r"\]\(([^)\s#]+)(?:#[^)\s]*)?\)")


def is_external_target(target):
    """Return True for absolute URIs and //network references.

    Absolute targets (``ftp://``, ``mailto:``, ``http://``, ...) and
    protocol-relative network references (``//host/path``) are never resolved
    against the local tree and are never read from disk or fetched.
    """
    if target.startswith("//"):
        return True
    return bool(urllib.parse.urlsplit(target).scheme)


def local_target_path(target):
    """Return the percent-decoded local path named by a link target.

    The URL query and fragment are ignored, so ``page.md?x=1#top`` resolves to
    ``page.md``, while percent escapes in the actual path are decoded. Returns
    an empty string when only a query/fragment remains.
    """
    path = target.split("#", 1)[0]
    path = path.split("?", 1)[0]
    return urllib.parse.unquote(path)


def check_markdown_links(root, relative_paths, violations):
    """Append a violation for every broken relative Markdown link.

    ``root`` is the directory the document paths are relative to and
    ``relative_paths`` is the list of documents to scan. Broken-link errors
    keep the original link target text.
    """
    for relative in relative_paths:
        path = os.path.join(root, relative)
        if not os.path.isfile(path):
            violations.append(f"live document missing: {relative}")
            continue
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
        base = os.path.dirname(path)
        for match in LINK_PATTERN.finditer(text):
            target = match.group(1)
            if is_external_target(target):
                continue
            local = local_target_path(target)
            if not local:
                continue
            resolved = os.path.normpath(os.path.join(base, local))
            if not os.path.exists(resolved):
                violations.append(f"{relative}: broken link -> {target}")
