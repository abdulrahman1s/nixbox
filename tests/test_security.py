import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import security


def flaw(identifier, product, score=9.8, vendor="v", target="*", listed="*", **limits):
    match = {"vulnerable": True, "criteria": f"cpe:2.3:a:{vendor}:{product}:{listed}:*:*:*:*:{target}:*:*", **limits}
    return {"id": identifier, "descriptions": [{"lang": "en", "value": "Bad."}],
            "metrics": {"cvssMetricV31": [{"cvssData": {"baseScore": score}}]}, "configurations": [{"nodes": [{"cpeMatch": [match]}]}]}


INSTALLED = {"tool": {"1.5": "/tool"}, "apache-httpd": {"2.4": "/httpd"}}


class SecurityTest(unittest.TestCase):
    def test_versions(self):
        for limits, hit in (({"versionEndExcluding": "1.6"}, True), ({"versionEndExcluding": "1.5"}, False),
                            ({"versionEndIncluding": "1.5"}, True), ({"versionStartIncluding": "1.0"}, False),
                            ({"versionStartIncluding": "1.5.1", "versionEndExcluding": "2"}, False), ({}, False)):
            self.assertEqual(bool(security.affected(flaw("CVE-1", "tool", **limits), INSTALLED)), hit, limits)
        self.assertTrue(security.affected(flaw("CVE-1", "tool", listed="1.5"), INSTALLED))

    def test_only_the_same_software(self):
        limits = {"versionEndExcluding": "9"}
        self.assertFalse(security.affected(flaw("CVE-1", "tool", target="wordpress", **limits), INSTALLED))
        self.assertFalse(security.affected(flaw("CVE-1", "http_server", vendor="akka", **limits), INSTALLED))
        self.assertTrue(security.affected(flaw("CVE-1", "http_server", vendor="apache", **limits), INSTALLED))
        windows = flaw("CVE-1", "tool", **limits)
        windows["configurations"][0]["operator"] = "AND"
        windows["configurations"][0]["nodes"].append(
            {"cpeMatch": [{"vulnerable": False, "criteria": "cpe:2.3:o:microsoft:windows:-:*:*:*:*:*:*:*"}]})
        self.assertFalse(security.affected(windows, INSTALLED))

    def test_assess_and_saving(self):
        flaws = [(flaw("CVE-1", "tool", versionEndExcluding="1.6"), False), (flaw("CVE-2", "tool", 7.5, versionEndExcluding="1.6"), True),
                 (flaw("CVE-3", "tool", versionEndExcluding="1.6"), False)]
        with mock.patch.object(security, "patched", return_value={"CVE-3"}):
            found, = security.assess(flaws, INSTALLED, {"tool": {"1.6": "/new"}})
            waiting, = security.assess(flaws, INSTALLED, {"tool": {"1.5.1": "/new"}})
        self.assertEqual(([entry.id for entry in found.flaws], found.fixed, found.attacked), (["CVE-2", "CVE-1"], "1.6", True))
        self.assertIsNone(waiting.fixed)
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            with mock.patch.multiple(security, fetch_flaws=lambda: [], packages=lambda _system: {}, assess=lambda *_: []), \
                    mock.patch.object(security.sizes, "load", return_value=None):
                saved = security.check(folder, folder)
            self.assertEqual(security.last_report(folder, folder), saved)
            self.assertIsNone(security.last_report(folder, Path("/")))
