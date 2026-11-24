"""Explicit, repository-owned evidence locations; never follow redirected storage."""
from pathlib import Path, PurePosixPath


def owned_directory(repo, relative):
    if (not isinstance(relative, str) or not relative or len(relative) > 240
            or '\\' in relative or ':' in relative):
        raise ValueError('evidence location must be a bounded relative POSIX path')
    parts = PurePosixPath(relative)
    if (parts.is_absolute() or '..' in parts.parts or not parts.parts
            or parts.as_posix() != relative):
        raise ValueError('evidence location escaped the workspace')
    root = Path(repo).resolve(strict=True)
    current = root
    for part in parts.parts:
        current = current / part
        if current.is_symlink():
            raise ValueError('linked evidence location refused')
    if not current.resolve().is_relative_to(root) or current.resolve() == root:
        raise ValueError('evidence location escaped the workspace')
    return current


def run_directory(repo, identity, relative='target', *, must_exist=False):
    if (not isinstance(identity, str) or not identity or '/' in identity
            or '\\' in identity or identity in ('.', '..') or ':' in identity):
        raise ValueError('invalid evidence identity')
    parent = owned_directory(repo, relative)
    out = parent / identity
    if out.is_symlink():
        raise ValueError('linked run evidence refused')
    if must_exist and (not out.is_dir() or out.resolve(strict=True).parent != parent.resolve(strict=True)):
        raise ValueError('run evidence is missing or redirected')
    return out
