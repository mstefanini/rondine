import json
import unittest

from check_version import versions
from update_flathub import update

URL = "https://github.com/me/App"

YAML = """\
modules:
  - name: other
    sources:
      - type: git
        url: https://example.com/other.git
        tag: v9
        commit: aaaa
  - name: app
    sources:
      - type: git  # ours
        url: https://github.com/me/app.git
        tag: v1
        commit: bbbb
      - cargo-sources.json
"""


class UpdateFlathub(unittest.TestCase):
    def test_changes_only_our_source(self):
        expected = YAML.replace("tag: v1", "tag: v2").replace("bbbb", "cccc")
        self.assertEqual(update(YAML, URL, "v2", "cccc"), expected)

    def test_url_first_and_quoted(self):
        text = "- url: 'https://github.com/me/App'\n  commit: \"b\"\n  tag: 'v1'\n- url: x\n  tag: v1\n"
        self.assertEqual(
            update(text, URL, "v2", "c"),
            "- url: 'https://github.com/me/App'\n  commit: \"c\"\n  tag: 'v2'\n- url: x\n  tag: v1\n",
        )

    def test_json(self):
        source = {"type": "git", "url": URL, "tag": "v1", "commit": "b"}
        text = json.dumps({"modules": [{"name": "a", "sources": [source, "x.json"]}]}, indent=4)
        changed = json.loads(update(text, URL, "v2", "c"))
        self.assertEqual(changed["modules"][0]["sources"][0], source | {"tag": "v2", "commit": "c"})

    def test_refuses_unexpected_manifests(self):
        for text in ("", YAML.replace("me/app", "me/fork"), YAML.replace("        commit: bbbb\n", "")):
            with self.assertRaises(ValueError):
                update(text, URL, "v2", "c")


class CheckVersion(unittest.TestCase):
    def test_tag_is_compared(self):
        self.assertEqual(versions(ref_type="tag", ref_name="v9.9")["tag"], "9.9")
        self.assertNotIn("tag", versions(ref_type="branch", ref_name="main"))


if __name__ == "__main__":
    unittest.main()
