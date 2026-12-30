import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("prune_releases", Path(__file__).resolve().parents[1] / "scripts/prune_releases.py")
prune = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prune)


def release(i, *, full=False, draft=False, pre=False, tag=None):
    tag = tag or f"v0.3.{i}"
    prefix = "EMA_" + tag[1:] + "_"
    names = ([prefix + suffix for suffix in (
        "aarch64.dmg", "x64.dmg", "x64-setup.exe", "x64_en-US.msi",
        "amd64.deb", "amd64.AppImage", "aarch64.app.tar.gz", "x64.app.tar.gz",
        "x64-setup.exe.sig", "x64_en-US.msi.sig", "amd64.AppImage.sig",
        "aarch64.app.tar.gz.sig", "x64.app.tar.gz.sig",
    )] + ["latest.json", "SHA256SUMS"]) if full else []
    return {"id": i, "tag_name": tag, "draft": draft, "prerelease": pre,
            "published_at": f"2026-12-30T00:{i:02}:00Z",
            "assets": [{"name": n, "size": 1, "state": "uploaded"} for n in names]}


class RetentionTests(unittest.TestCase):
    def test_only_five(self):
        keep, delete = prune.plan([release(i) for i in range(1, 6)], 5)
        self.assertEqual(len(keep), 5)
        self.assertEqual(delete, [])

    def test_latest_and_full_outside_five(self):
        data = [release(i, full=i in (1, 2)) for i in range(1, 10)]
        keep, delete = prune.plan(data, 3)
        self.assertEqual({r["id"] for r in keep}, {2, 3, 5, 6, 7, 8, 9})
        self.assertEqual({r["id"] for r in delete}, {1, 4})

    def test_draft_preview_nonversion_excluded(self):
        data = [release(i) for i in range(1, 8)] + [
            release(8, draft=True), release(9, pre=True), release(10, tag="nightly")
        ]
        keep, delete = prune.plan(data, 7)
        self.assertEqual({r["id"] for r in keep}, {3, 4, 5, 6, 7})
        self.assertEqual({r["id"] for r in delete}, {1, 2})

    def test_partial_assets_not_full(self):
        item = release(1, full=True)
        item["assets"][0]["size"] = 0
        self.assertFalse(prune.full_platform(item))

    def test_missing_latest_fails_closed(self):
        with self.assertRaises(ValueError):
            prune.plan([release(1)], 2)


if __name__ == "__main__":
    unittest.main()
