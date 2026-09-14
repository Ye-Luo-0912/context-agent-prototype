#!/usr/bin/env python3
"""Markdown link validation for the document-consistency gate.

This module owns the mechanical check that every relative Markdown link in a
set of documents resolves to a real file on disk. It is deliberately free of
any module-level state so it can be exercised independently on any supplied
root directory and list of relative paths.

Resolution rules:

* Local targets have their URL query string and fragment stripped before the
  file is resolved, and the remaining path is percent-decoded so encoded
  characters (e.g. ``space%20name.md``) map to the real file name.
* Absolute URI targets (any scheme such as ``http://``, ``https://``,
  ``mailto:`` or ``ftp://``) and protocol-relative network references that
  begin with ``//`` are skipped without ever being read from disk or fetched.
* The original link target is preserved verbatim in broken-link errors.
"""

import os
import re
import urllib.parse

# Mirrors the pattern used by the original gate so error text and matched
# targets stay byte-for-byte compatible with prior behavior.
LINK_PATTERN = re.compile(r"\]\(([^)\s#]+)(?:#[^)\s]*)?\)")


def _is_remote(target):
    """Return True for absolute-URI or protocol-relative (//host) targets."""
    if target.startswith("//"):
        return True
    return bool(urllib.parse.urlsplit(target).scheme)


def _local_path(target):
    """Return the on-disk portion of a local target (no query/fragment),
    percent-decoded and ready to join against the document directory."""
    return urllib.parse.unquote(urllib.parse.urlsplit(target).path)


def check_markdown_links(root, relative_paths, violations):
    """Validate Markdown links in each document under ``root``.

    ``relative_paths`` are resolved against ``root``; ``violations`` is the
    list that receives human-readable failure messages. A missing document
    is reported once and its links are not inspected.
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
            if _is_remote(target):
                continue
            resolved = os.path.normpath(os.path.join(base, _local_path(target)))
            if not os.path.exists(resolved):
                violations.append(f"{relative}: broken link -> {target}")
