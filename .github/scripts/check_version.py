"""Fails unless Cargo.toml, Cargo.lock, the metainfo and the tag name one version."""

import os
import sys
import tomllib
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def versions(root=ROOT, ref_type="", ref_name=""):
    cargo = tomllib.loads((root / "Cargo.toml").read_text())["package"]
    lock = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    metainfo = ET.parse(next((root / "assets/desktop").glob("*.metainfo.xml")))
    found = {
        "Cargo.toml": cargo["version"],
        "Cargo.lock": next(p["version"] for p in lock if p["name"] == cargo["name"]),
        "metainfo": metainfo.find("releases/release").get("version"),
    }
    if ref_type == "tag":
        found["tag"] = ref_name.removeprefix("v")
    return found


if __name__ == "__main__":
    found = versions(
        ref_type=os.environ.get("GITHUB_REF_TYPE", ""),
        ref_name=os.environ.get("GITHUB_REF_NAME", ""),
    )
    print(", ".join(f"{name}: {version}" for name, version in found.items()))
    if len(set(found.values())) != 1:
        sys.exit("versions differ")
