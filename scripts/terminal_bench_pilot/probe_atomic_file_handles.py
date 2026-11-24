"""Supplier-free OS reproducer of the actual post-rename handle failure."""
import json
import os
from pathlib import Path
import tempfile


def main():
    root = Path("/probe")
    folder = Path(tempfile.mkdtemp(prefix="atomic-handles-", dir=root))
    parent = os.open(folder, os.O_RDONLY | os.O_DIRECTORY)
    staged = os.open("staged.tmp", os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=parent)
    report = {}
    try:
        os.write(staged, b"staged contents")
        os.fsync(staged)
        before = os.fstat(staged)
        report["before"] = {"dev": before.st_dev, "ino": before.st_ino}
        os.rename("staged.tmp", "target.txt", src_dir_fd=parent, dst_dir_fd=parent)
        for name, probe in (("old_handle_metadata", lambda: os.fstat(staged)),
                            ("named_target_metadata", lambda: os.stat("target.txt", dir_fd=parent, follow_symlinks=False))):
            try:
                metadata = probe()
                report[name] = {"dev": metadata.st_dev, "ino": metadata.st_ino, "ok": True}
            except OSError as error:
                report[name] = {"ok": False, "errno": error.errno}
        for name, opener in (("old_parent_open", lambda: os.open("target.txt", os.O_RDONLY | os.O_NOFOLLOW, dir_fd=parent)),
                             ("absolute_open", lambda: os.open(folder / "target.txt", os.O_RDONLY | os.O_NOFOLLOW))):
            try:
                fresh = opener()
                try:
                    metadata = os.fstat(fresh)
                    report[name] = {"ok": True, "dev": metadata.st_dev, "ino": metadata.st_ino,
                                    "contents": os.read(fresh, 100).decode()}
                finally:
                    os.close(fresh)
            except OSError as error:
                report[name] = {"ok": False, "errno": error.errno}
        new_parent = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            old_meta, new_meta = os.fstat(parent), os.fstat(new_parent)
            report["parent_identity_equal"] = (old_meta.st_dev, old_meta.st_ino) == (new_meta.st_dev, new_meta.st_ino)
            try:
                fresh = os.open("target.txt", os.O_RDONLY | os.O_NOFOLLOW, dir_fd=new_parent)
                try:
                    report["new_parent_open"] = {"ok": True, "contents": os.read(fresh, 100).decode()}
                finally:
                    os.close(fresh)
            except OSError as error:
                report["new_parent_open"] = {"ok": False, "errno": error.errno}
        finally:
            os.close(new_parent)
        os.close(staged)
        staged = None
        try:
            fresh = os.open("target.txt", os.O_RDONLY | os.O_NOFOLLOW, dir_fd=parent)
            try:
                metadata = os.fstat(fresh)
                report["after_staging_close"] = {"ok": True, "dev": metadata.st_dev,
                    "ino": metadata.st_ino, "contents": os.read(fresh, 100).decode()}
            finally:
                os.close(fresh)
        except OSError as error:
            report["after_staging_close"] = {"ok": False, "errno": error.errno}
    finally:
        if staged is not None:
            os.close(staged)
        os.close(parent)
    print(json.dumps(report))


if __name__ == "__main__":
    main()
