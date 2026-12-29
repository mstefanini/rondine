"""Sets the tag and commit of this project's git source in a Flathub manifest.

Only those two values change, so comments and layout stay as their author
wrote them.
"""

import argparse
import re
import sys
from pathlib import Path


def normalize(url):
    return url.strip("\"', ").removesuffix("/").removesuffix(".git").lower()


def update(text, url, tag, commit):
    """Handles YAML and JSON manifests with one `key: value` per line."""
    lines = text.splitlines(keepends=True)
    entry = re.compile(r"""^(\s*(?:-\s+)?)(["']?)(\w[\w-]*)\2(\s*:\s*)(.*?)(,?\s*)$""", re.S)
    found = [i for i, line in enumerate(lines)
             if (m := entry.match(line)) and m[3] == "url" and normalize(m[5]) == normalize(url)]
    if len(found) != 1:
        raise ValueError(f"expected one source with url {url}, found {len(found)}")

    def column(index):
        return len(entry.match(lines[index])[1])

    def starts_item(index):
        return entry.match(lines[index])[1].lstrip().startswith("-")

    # The keys of one source are neighbouring lines at the same column.
    first = last = found[0]
    while not starts_item(first) and entry.match(lines[first - 1]) and column(first - 1) == column(first):
        first -= 1
    while (last + 1 < len(lines) and entry.match(lines[last + 1])
           and column(last + 1) == column(last) and not starts_item(last + 1)):
        last += 1

    missing = {"tag": tag, "commit": commit}
    for i in range(first, last + 1):
        m = entry.match(lines[i])
        if m[3] in missing:
            quote = m[5][0] if m[5][:1] in ('"', "'") else ""
            value = f"{quote}{missing.pop(m[3])}{quote}"
            lines[i] = f"{m[1]}{m[2]}{m[3]}{m[2]}{m[4]}{value}{m[6]}"
    if missing:
        raise ValueError(f"the source needs these keys: {', '.join(missing)}")
    return "".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="checkout of the Flathub repository")
    parser.add_argument("--url", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--commit", required=True)
    args = parser.parse_args()
    app_id = args.url.rstrip("/").split("/")
    app_id = f"io.github.{app_id[-2]}.{app_id[-1]}".lower()
    manifests = [p for p in args.package.iterdir()
                 if p.suffix in (".yml", ".yaml", ".json") and p.stem.lower() == app_id]
    if len(manifests) != 1:
        sys.exit(f"expected one manifest named {app_id}, found {len(manifests)}")
    text = manifests[0].read_text()
    try:
        manifests[0].write_text(update(text, args.url, args.tag, args.commit))
    except ValueError as err:
        sys.exit(str(err))


if __name__ == "__main__":
    main()
