#!/usr/bin/env nix-shell
#!nix-shell -i python -p python3 git

# Generate kernel VEX metadata for an L4T release from the pinned kernel git rev
# and the Linux CNA vulns.git repository.
#
# Usage:
#   ./sourceinfo/kernel-vulns-update.py r35.7.0
#   ./sourceinfo/kernel-vulns-update.py r36.5.2

import argparse
import bz2
import json
import re
import subprocess
import tempfile
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path

VULNS_GIT_URL = "https://git.kernel.org/pub/scm/linux/security/vulns.git"
UBUNTU_OVAL_URL = (
    "https://security-metadata.canonical.com/oval/com.ubuntu.{series}.cve.oval.xml.bz2"
)

KERNEL_REPOS = {
    "35": ("kernel/kernel-5.10", "2020-12-01", None),
    "36": ("kernel/kernel-jammy-src", "2021-10-01", "jammy"),
    "39": ("kernel/kernel-noble", "2024-01-01", "noble"),
}

SHA_RE = re.compile(
    r"(?:commit\s+([0-9a-f]{12,40})\s+upstream\.?"
    r"|(?:cherry picked|backported) from commit\s+([0-9a-f]{12,40})"
    r"|Upstream commit\s+([0-9a-f]{12,40}))",
    re.IGNORECASE,
)
FIXES_RE = re.compile(r"^\s*Fixes:\s+([0-9a-f]{12,40})\b", re.MULTILINE)
CVE_RE = re.compile(r"\bCVE-\d{4}-\d{4,7}\b")
KERNEL_VER_RE = re.compile(r'version\s*=\s*"(\d+\.\d+\.\d+)"')
UBUNTU_REL_RE = re.compile(
    r"^UBUNTU:\s+Ubuntu-([a-z0-9-]+?)-(\d+\.\d+\.\d+-\d+\.\d+\S*)$"
)
SUBJ_PREFIX_RE = re.compile(r"^(?:\[?UPSTREAM\]?:?\s*|UBUNTU:\s*SAUCE:\s*)")
OVAL_NS = {"oval": "http://oval.mitre.org/XMLSchema/oval-definitions-5"}
OVAL_CVE_RE = re.compile(r"^(CVE-\d{4}-\d{4,7})\b")


def parse_ver(v: str) -> tuple[int, int, int]:
    base = v.split("-")[0]
    parts = [int(p) for p in base.split(".") if p.isdigit()]
    while len(parts) < 3:
        parts.append(0)
    return (parts[0], parts[1], parts[2])


def is_mainline_ver(v: str) -> bool:
    base = v.split("-")[0]
    parts = base.split(".")
    return len(parts) <= 2 or (len(parts) == 3 and parts[2] == "0")


def version_is_affected_by_dyad(
    base_ver: tuple[int, int, int], pairs: list[tuple[str, str, str, str]]
) -> bool:
    major_minor = base_ver[:2]
    branch_affected = False
    branch_fixed_at_or_before = False
    mainline_fixed_before_branch = False
    min_intro = None

    for intro_v, _intro_sha, fix_v, _fix_sha in pairs:
        iv = parse_ver(intro_v) if (intro_v and intro_v != "0") else (0, 0, 0)
        fv = parse_ver(fix_v) if (fix_v and fix_v != "0") else None

        if iv != (0, 0, 0):
            if min_intro is None or iv < min_intro:
                min_intro = iv

        if (iv[:2] == major_minor) or (fv is not None and fv[:2] == major_minor):
            if iv <= base_ver:
                if fv is not None and fv[:2] == major_minor and fv <= base_ver:
                    branch_fixed_at_or_before = True
                else:
                    branch_affected = True

        if fv is not None and is_mainline_ver(fix_v) and fv[:2] < major_minor:
            mainline_fixed_before_branch = True

    if branch_fixed_at_or_before:
        return False
    if branch_affected:
        return True
    if mainline_fixed_before_branch:
        return False
    if min_intro is not None and base_ver < min_intro:
        return False
    return True


def load_vulns_index(vulns_dir: Path, base_ver: tuple[int, int, int]) -> tuple[
    dict[str, list[str]],
    dict[str, list[tuple[str, set[str]]]],
    set[str],
    set[str],
]:
    sha12_to_cves: dict[str, list[str]] = {}
    title_to_cves: dict[str, list[tuple[str, set[str]]]] = {}
    affected_cves: set[str] = set()
    already_fixed_upstream: set[str] = set()
    published = vulns_dir / "cve" / "published"
    for dyad_path in published.rglob("*.dyad"):
        cve = dyad_path.stem
        pairs = []
        with dyad_path.open() as fd:
            for line in fd:
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                parts = line.split(":")
                if len(parts) == 4:
                    pairs.append((parts[0], parts[1], parts[2], parts[3]))
        if not pairs:
            continue
        if not version_is_affected_by_dyad(base_ver, pairs):
            already_fixed_upstream.add(cve)
            continue
        affected_cves.add(cve)
        intro_shas: set[str] = set()
        for _iv, isha, _fv, fsha in pairs:
            if isha and isha != "0" and len(isha) >= 12:
                intro_shas.add(isha[:12].lower())
            if fsha and fsha != "0" and len(fsha) == 40:
                sha12_to_cves.setdefault(fsha[:12].lower(), []).append(cve)
        json_path = dyad_path.with_suffix(".json")
        if json_path.exists():
            try:
                cna = json.loads(json_path.read_text())["containers"]["cna"]
                title = cna.get("title", "").strip()
                if title and len(title) >= 20:
                    title_to_cves.setdefault(title, []).append((cve, intro_shas))
            except (KeyError, ValueError):
                pass
    return sha12_to_cves, title_to_cves, affected_cves, already_fixed_upstream


def scan_repo(
    repo_dir: Path,
    rev: str,
    since: str,
    sha12_to_cves: dict[str, list[str]],
    title_to_cves: dict[str, list[tuple[str, set[str]]]],
    affected_cves: set[str],
) -> dict[str, dict[str, str]]:
    out = subprocess.check_output(
        [
            "git",
            "-C",
            str(repo_dir),
            "log",
            f"--since={since}",
            "--format=%x1e%H%x1f%s%x1f%b",
            rev,
        ],
        text=True,
        errors="replace",
    )
    matched_by_sha: dict[str, dict[str, str]] = {}
    matched_by_title: dict[str, dict[str, str]] = {}
    matched_by_tag: dict[str, dict[str, str]] = {}

    for entry in out.split("\x1e"):
        if not entry.strip():
            continue
        parts = entry.split("\x1f", 2)
        if len(parts) < 3:
            continue
        commit_sha, subject, body = parts[0].strip(), parts[1].strip(), parts[2]
        if subject.startswith(
            ("UBUNTU: [Config]", "UBUNTU: Packaging", "UBUNTU: Ubuntu-")
        ):
            continue

        candidate_shas = [commit_sha]
        for match in SHA_RE.finditer(body):
            for group in match.groups():
                if group:
                    candidate_shas.append(group.lower())

        for csha in candidate_shas:
            csha12 = csha[:12].lower()
            if csha12 in sha12_to_cves:
                for cve in sha12_to_cves[csha12]:
                    if cve not in matched_by_sha:
                        matched_by_sha[cve] = {
                            "commit": commit_sha,
                            "upstream_commit": csha,
                            "subject": subject,
                        }

        if not subject.startswith("Revert "):
            norm_subj = SUBJ_PREFIX_RE.sub("", subject).strip()
            if norm_subj in title_to_cves:
                commit_fixes = {
                    m.group(1)[:12].lower() for m in FIXES_RE.finditer(body)
                }
                for cve, intro_shas in title_to_cves[norm_subj]:
                    if cve in matched_by_sha or cve in matched_by_title:
                        continue
                    if not intro_shas or (commit_fixes & intro_shas):
                        matched_by_title[cve] = {
                            "commit": commit_sha,
                            "subject": subject,
                        }

        for cve in CVE_RE.findall(subject + "\n" + body):
            if (
                cve in affected_cves
                and cve not in matched_by_sha
                and cve not in matched_by_title
                and cve not in matched_by_tag
            ):
                matched_by_tag[cve] = {
                    "commit": commit_sha,
                    "subject": subject,
                }

    return {**matched_by_tag, **matched_by_title, **matched_by_sha}


def parse_ubuntu_ver(v: str) -> tuple[int, ...]:
    return tuple(int(x) for x in re.findall(r"\d+", v))


def detect_ubuntu_kernel_release(repo_dir: Path, rev: str) -> tuple[str, str] | None:
    out = subprocess.check_output(
        [
            "git",
            "-C",
            str(repo_dir),
            "log",
            "-n",
            "5",
            "--grep=^UBUNTU: Ubuntu-",
            "--format=%s",
            rev,
        ],
        text=True,
        errors="replace",
    )
    for line in out.splitlines():
        match = UBUNTU_REL_RE.match(line.strip())
        if match:
            return f"linux-{match.group(1)}", match.group(2)
    return None


def load_ubuntu_oval_fixes(
    oval_path: Path,
    series: str,
    flavor: str,
    current_ver: str,
    already_fixed_upstream: set[str],
) -> dict[str, dict[str, str]]:
    current_tuple = parse_ubuntu_ver(current_ver)
    fixed_re = re.compile(
        rf"^'{re.escape(flavor)}' kernel in {re.escape(series)} was vulnerable "
        r"but has been fixed \(note: '([^']+)'\)\.$"
    )
    fixed: dict[str, dict[str, str]] = {}
    with bz2.open(oval_path, "rb") as fd:
        for _event, elem in ET.iterparse(fd, events=("end",)):
            if elem.tag == f"{{{OVAL_NS['oval']}}}definition":
                title_el = elem.find("oval:metadata/oval:title", OVAL_NS)
                if title_el is not None and title_el.text:
                    m_cve = OVAL_CVE_RE.match(title_el.text)
                    if m_cve:
                        cve = m_cve.group(1)
                        if cve not in already_fixed_upstream:
                            for crit in elem.iter(f"{{{OVAL_NS['oval']}}}criterion"):
                                m_fix = fixed_re.match(crit.attrib.get("comment", ""))
                                if (
                                    m_fix
                                    and parse_ubuntu_ver(m_fix.group(1))
                                    <= current_tuple
                                ):
                                    fixed[cve] = {
                                        "ubuntu_flavor": flavor,
                                        "ubuntu_fixed_version": m_fix.group(1),
                                        "ubuntu_base_version": current_ver,
                                        "ubuntu_series": series,
                                    }
                elem.clear()
    return fixed


def fetch_bare_repo(repo_dir: Path, url: str, rev: str) -> None:
    subprocess.run(["git", "init", "--bare", "-q", str(repo_dir)], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(repo_dir),
            "fetch",
            "--filter=tree:0",
            "--no-tags",
            url,
            rev,
        ],
        check=True,
    )


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate kernel VEX JSON for a JetPack L4T release."
    )
    parser.add_argument("l4t_version", help="L4T release version, e.g. r35.7.0")
    parser.add_argument(
        "--vulns-dir",
        type=Path,
        help="Path to an existing checkout of Linux security/vulns.git",
    )
    parser.add_argument(
        "--repo-dir",
        type=Path,
        help="Path to an existing git clone containing the pinned kernel rev",
    )
    parser.add_argument(
        "--oval-file",
        type=Path,
        help="Path to an existing Canonical Ubuntu OVAL .xml.bz2 file",
    )
    args = parser.parse_args()

    version = args.l4t_version.removeprefix("r")
    major = version.split(".")[0]
    if major not in KERNEL_REPOS:
        raise SystemExit(f"Unsupported L4T major version: r{major}")

    repo_root = Path(__file__).resolve().parent.parent
    sourceinfo_dir = repo_root / "sourceinfo"
    gitrepos_path = sourceinfo_dir / f"r{version}-gitrepos.json"
    gitrepos = json.loads(gitrepos_path.read_text())

    repo_key, since, ubuntu_series = KERNEL_REPOS[major]
    repo_info = gitrepos[repo_key]
    url = repo_info["url"]
    rev = repo_info["rev"]

    kernel_nix = (
        repo_root / "pkgs" / "kernels" / f"r{major}" / "default.nix"
    ).read_text()
    ver_match = KERNEL_VER_RE.search(kernel_nix)
    if ver_match is None:
        raise SystemExit(f"Could not determine kernel version for r{major}")
    kver = ver_match.group(1)

    with tempfile.TemporaryDirectory(prefix="jetpack-kernel-vulns-") as tmp:
        tmp_path = Path(tmp)
        vulns_dir = args.vulns_dir
        if vulns_dir is None:
            vulns_dir = tmp_path / "vulns"
            subprocess.run(
                ["git", "clone", "--depth=1", VULNS_GIT_URL, str(vulns_dir)],
                check=True,
            )

        repo_dir = args.repo_dir
        if repo_dir is None:
            repo_dir = tmp_path / "kernel.git"
            fetch_bare_repo(repo_dir, url, rev)

        sha12_to_cves, title_to_cves, affected_cves, already_fixed_upstream = (
            load_vulns_index(vulns_dir, parse_ver(kver))
        )
        matched = scan_repo(
            repo_dir, rev, since, sha12_to_cves, title_to_cves, affected_cves
        )

        oval_fixes: dict[str, dict[str, str]] = {}
        if ubuntu_series is not None:
            ubuntu_rel = detect_ubuntu_kernel_release(repo_dir, rev)
            if ubuntu_rel is not None:
                flavor, current_ubuntu_ver = ubuntu_rel
                oval_path = args.oval_file
                if oval_path is None:
                    oval_path = tmp_path / f"{ubuntu_series}.oval.xml.bz2"
                    urllib.request.urlretrieve(
                        UBUNTU_OVAL_URL.format(series=ubuntu_series), oval_path
                    )
                oval_fixes = load_ubuntu_oval_fixes(
                    oval_path,
                    ubuntu_series,
                    flavor,
                    current_ubuntu_ver,
                    already_fixed_upstream,
                )

    out_path = sourceinfo_dir / f"r{version}-kernel-vulns.json"
    cves = {}
    for cve in sorted(set(matched) | set(oval_fixes)):
        entry: dict[str, str] = {}
        if cve in matched:
            info = matched[cve]
            entry["commit"] = info["commit"]
            if "upstream_commit" in info:
                entry["upstream_commit"] = info["upstream_commit"]
            upstream_note = (
                f" (upstream {info['upstream_commit'][:12]})"
                if "upstream_commit" in info
                else ""
            )
            entry["detail"] = (
                f"Backported in NVIDIA L4T r{version} kernel commit "
                f"{info['commit'][:12]}{upstream_note}: {info['subject']}"
            )
        else:
            oinfo = oval_fixes[cve]
            entry["ubuntu_fixed_version"] = oinfo["ubuntu_fixed_version"]
            entry["detail"] = (
                f"Fixed in Ubuntu {oinfo['ubuntu_series']} {oinfo['ubuntu_flavor']} "
                f"{oinfo['ubuntu_fixed_version']} (L4T r{version} is based on "
                f"{oinfo['ubuntu_base_version']}, https://ubuntu.com/security/{cve})"
            )
        cves[cve] = entry

    out_data = {
        "cves": cves,
        "kernel_version": kver,
        "l4t": f"r{version}",
        "repo": repo_key,
        "rev": rev,
    }
    out_path.write_text(json.dumps(out_data, indent=2, sort_keys=True) + "\n")
    print(f"Wrote {len(cves)} CVEs to {out_path}")


if __name__ == "__main__":
    main()
