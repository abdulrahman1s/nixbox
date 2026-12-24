"""Known flaws in the installed system that are worth acting on.

Asks the US vulnerability database (NVD) for two lists: flaws known to be used
in attacks, and critical ones of the past year. That is about 3 MB; scanning
for everything would take hundreds. Packages are matched by name and version,
so a flaw can be listed that Nix's package has already fixed with a patch.
"""

import json
import re
import subprocess
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path

from . import sizes
from .settings import SETTINGS
from .sources import SourceError, fetch_json, version_key

API = "https://services.nvd.nist.gov/rest/json/cves/2.0"
WINDOW = 119  # days; the longest period one request may cover
WINDOWS = 3
PREPARED = Path((SETTINGS.system or {}).get("prefetchedSystem") or "/var/empty/none")
LINUX = {"*", "-", "linux", "linux_kernel", "unix"}
# Names in the database that differ from the ones in nixpkgs.
ALIASES = {
    ("apache", "http-server"): "apache-httpd", ("nodejs", "node.js"): "nodejs", ("python", "python"): "python3",
    ("google", "chrome"): "chromium", ("videolan", "vlc-media-player"): "vlc",
}
OUTPUTS = r"(?:-(?:bin|dev|lib|out|man|doc|info|data|debug|static|terminfo|modules|unwrapped|wrapped|getent|sandboxed))*"


@dataclass
class Flaw:
    id: str
    score: float
    attacked: bool
    summary: str

    @property
    def link(self):
        return f"https://nvd.nist.gov/vuln/detail/{self.id}"


@dataclass
class Finding:
    package: str
    version: str
    fixed: str | None  # version in the prepared system update that has no such flaw
    flaws: list[Flaw]  # worst first
    used_by: list[str] = field(default_factory=list)  # apps

    @property
    def attacked(self):
        return any(flaw.attacked for flaw in self.flaws)


@dataclass
class Report:
    checked: float
    system: str
    findings: list[Finding]


def fetch_flaws(now=None):
    now = now or datetime.now(timezone.utc)
    queries = ["hasKev&noRejected"]
    for number in range(WINDOWS):
        end = now - timedelta(days=WINDOW * number)
        dates = urllib.parse.urlencode({
            "pubStartDate": f"{end - timedelta(days=WINDOW):%Y-%m-%dT%H:%M:%S}.000", "pubEndDate": f"{end:%Y-%m-%dT%H:%M:%S}.000"})
        queries.append(f"noRejected&cvssV3Severity=CRITICAL&{dates}")
    with ThreadPoolExecutor(max_workers=2) as pool:
        answers = list(pool.map(lambda query: fetch_json(f"{API}?{query}"), queries))
    found = {}
    for number, answer in enumerate(answers):
        for entry in answer["vulnerabilities"]:
            found.setdefault(entry["cve"]["id"], (entry["cve"], number == 0))
    return list(found.values())


def packages(system):
    """{name: {version: store path}} of everything a system uses."""
    result = subprocess.run(["nix-store", "--query", "--requisites", str(system)], capture_output=True, text=True)
    if result.returncode:
        raise SourceError("the installed packages could not be listed")
    found = {}
    for path in result.stdout.split():
        match = re.fullmatch(rf"(.+?)-(\d[\w.+]*){OUTPUTS}", path[44:])
        if match:
            found.setdefault(match[1].lower(), {})[match[2]] = path
    # The kernel's package name holds its flavour, e.g. linux-cachyos.
    for folder in (Path(system) / "kernel-modules/lib/modules").glob("*"):
        found["linux-kernel"] = {re.match(r"[\d.]+", folder.name)[0].rstrip("."): str(folder.resolve())[:folder.resolve().as_posix().find("/lib/")]}
    return found


def _bounds(match, listed):
    """Whether a version test from a CPE match; None without any limit."""
    tests = [(key, version_key(match[name])) for name, key in (
        ("versionStartIncluding", "ge"), ("versionStartExcluding", "gt"),
        ("versionEndIncluding", "le"), ("versionEndExcluding", "lt")) if match.get(name)]
    if tests:
        if not any(key in ("le", "lt") for key, _ in tests):
            return None
        return lambda version: all(
            {"ge": version >= limit, "gt": version > limit, "le": version <= limit, "lt": version < limit}[key] for key, limit in tests)
    if listed in ("*", "-"):
        return None  # every version ever, or unknown: says nothing about this one
    return lambda version: version == version_key(listed)


def _elsewhere(configuration):
    """Whether a flaw only exists on another system, such as Windows."""
    if configuration.get("operator") != "AND":
        return False
    for node in configuration["nodes"]:
        platforms = [match["criteria"].split(":")[4] for match in node["cpeMatch"] if not match["vulnerable"]]
        if platforms and len(platforms) == len(node["cpeMatch"]) and not any("linux" in name or "nixos" in name for name in platforms):
            return True
    return False


def affected(cve, installed):
    """{(package, version)} of the installed packages a flaw applies to."""
    hits = set()
    for configuration in cve.get("configurations", []):
        if _elsewhere(configuration):
            continue
        for node in configuration["nodes"]:
            for match in node["cpeMatch"]:
                fields = re.split(r"(?<!\\):", match["criteria"])
                if not match["vulnerable"] or len(fields) < 11 or fields[2] == "h" or fields[10] not in LINUX:
                    continue
                name = fields[4].replace("\\", "").replace("_", "-").lower()
                name = ALIASES.get((fields[3], name), name)
                versions = installed.get(name)
                applies = versions and _bounds(match, fields[5].replace("\\", ""))
                if applies:
                    hits.update((name, version) for version in versions if applies(version_key(version)))
    return hits


def _score(cve):
    metrics = cve.get("metrics", {})
    for kind in ("cvssMetricV31", "cvssMetricV30", "cvssMetricV40", "cvssMetricV2"):
        if metrics.get(kind):
            return max(metric["cvssData"]["baseScore"] for metric in metrics[kind])
    return 0.0


def patched(path, ids):
    """The flaws a package's build recipe names in a patch, so has fixed."""
    result = subprocess.run(["nix", "derivation", "show", path], capture_output=True, text=True)
    return {identifier for identifier in ids if identifier.lower() in result.stdout.lower()}


def assess(flaws, installed, prepared):
    """Findings for the installed packages, most urgent first."""
    grouped = {}
    for cve, attacked in flaws:
        for package, version in affected(cve, installed):
            text = next((item["value"] for item in cve.get("descriptions", []) if item["lang"] == "en"), "")
            flaw = Flaw(cve["id"], _score(cve), attacked, " ".join(text.split()))
            still = {name for name, _ in affected(cve, prepared)}
            grouped.setdefault((package, version), []).append((flaw, package not in still))
    findings = []
    for (package, version), entries in grouped.items():
        fixed = patched(installed[package][version], [flaw.id for flaw, _ in entries])
        entries = [(flaw, gone) for flaw, gone in entries if flaw.id not in fixed]
        if not entries:
            continue
        newer = max(prepared.get(package, {}), key=version_key, default=None)
        if not newer or version_key(newer) <= version_key(version) or not all(gone for _, gone in entries):
            newer = None
        ordered = sorted((flaw for flaw, _ in entries), key=lambda flaw: (not flaw.attacked, -flaw.score))
        findings.append(Finding(package, version, newer, ordered))
    return sorted(findings, key=lambda found: (not found.attacked, found.fixed is None, -found.flaws[0].score, found.package))


def check(folder, system=Path("/run/current-system")):
    system = system.resolve()
    with ThreadPoolExecutor(max_workers=4) as pool:
        flaws, installed = pool.submit(fetch_flaws), pool.submit(packages, system)
        prepared = pool.submit(packages, PREPARED.resolve()) if PREPARED.exists() else None
        graph = pool.submit(sizes.load, system)
        report = Report(datetime.now().timestamp(), str(system),
                        assess(flaws.result(), installed.result(), prepared.result() if prepared else {}))
        for found in report.findings:
            place = graph.result()[0].owner.get(installed.result()[found.package][found.version])
            if place:
                found.used_by = list(dict.fromkeys(app.name for app in graph.result()[0].used_by(place)))
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "security.json").write_text(json.dumps(asdict(report)))
    return report


def last_report(folder, system=Path("/run/current-system")):
    """The previous check, unless the system has changed since."""
    try:
        saved = json.loads((folder / "security.json").read_text())
        if saved["system"] != str(system.resolve()):
            return None
        return Report(saved["checked"], saved["system"], [
            Finding(**{**found, "flaws": [Flaw(**flaw) for flaw in found["flaws"]]}) for found in saved["findings"]])
    except (OSError, ValueError, KeyError, TypeError):
        return None
