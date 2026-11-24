import json
import os
from pathlib import Path
import sys
import tempfile

from .parse import parse_events
from .report import summarize


def main():
    temporary = None
    try:
        if len(sys.argv) != 3:
            raise ValueError("usage: python -m rollup INPUT OUTPUT")
        source, destination = map(Path, sys.argv[1:])
        if source.resolve() == destination.resolve():
            raise ValueError("input and output must differ")
        with source.open(encoding="utf-8") as stream:
            result = summarize(parse_events(stream))
        data = json.dumps(result, ensure_ascii=False, sort_keys=True) + "\n"
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=destination.parent,
                                         delete=False, prefix=".rollup-") as output:
            temporary = Path(output.name)
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, destination)
        temporary = None
        return 0
    except (ValueError, OSError) as error:
        print(str(error), file=sys.stderr)
        return 2
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


if __name__ == "__main__":
    sys.exit(main())
