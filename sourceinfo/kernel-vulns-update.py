#!/usr/bin/env nix-shell
#!nix-shell -i python -p python3 git

# Generate kernel VEX metadata for an L4T release from the pinned kernel git rev
# and the Linux CNA vulns.git repository.
#
# Usage:
#   ./sourceinfo/kernel-vulns-update.py r35.7.0
#   ./sourceinfo/kernel-vulns-update.py r36.5.2

import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

VULNS_GIT_URL = "https://git.kernel.org/pub/scm/linux/security/vulns.git"

KERNEL_REPOS = {
    "35": ("kernel/kernel-5.10", "2020-12-01"),
    "36": ("kernel/kernel-jammy-src", "2021-10-01"),
    "39": ("kernel/kernel-noble", "2024-01-01"),
}

SHA_RE = re.compile(
    r"(?:commit\s+([0-9a-f]{40})\s+upstream\.?"
    r"|(?:cherry picked|backported) from commit\s+([0-9a-f]{40})"
    r"|Upstream commit\s+([0-9a-f]{40}))",
    re.IGNORECASE,
)
CVE_RE = re.compile(r"\bCVE-\d{4}-\d{4,7}\b")
KERNEL_VER_RE = re.compile(r'version\s*=\s*"(\d+\.\d+\.\d+)"')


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


def load_vulns_index(
    vulns_dir: Path, base_ver: tuple[int, int, int]
) -> tuple[dict[str, list[str]], set[str]]:
    sha_to_cves: dict[str, list[str]] = {}
    affected_cves: set[str] = set()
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
        if not pairs or not version_is_affected_by_dyad(base_ver, pairs):
            continue
        affected_cves.add(cve)
        for _iv, _isha, _fv, fsha in pairs:
            if fsha and fsha != "0" and len(fsha) == 40:
                sha_to_cves.setdefault(fsha, []).append(cve)
    return sha_to_cves, affected_cves


def scan_repo(
    repo_dir: Path,
    rev: str,
    since: str,
    sha_to_cves: dict[str, list[str]],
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
            if csha in sha_to_cves:
                for cve in sha_to_cves[csha]:
                    if cve not in matched_by_sha:
                        matched_by_sha[cve] = {
                            "commit": commit_sha,
                            "upstream_commit": csha,
                            "subject": subject,
                        }

        for cve in CVE_RE.findall(subject + "\n" + body):
            if (
                cve in affected_cves
                and cve not in matched_by_sha
                and cve not in matched_by_tag
            ):
                matched_by_tag[cve] = {
                    "commit": commit_sha,
                    "subject": subject,
                }

    return {**matched_by_tag, **matched_by_sha}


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
    args = parser.parse_args()

    version = args.l4t_version.removeprefix("r")
    major = version.split(".")[0]
    if major not in KERNEL_REPOS:
        raise SystemExit(f"Unsupported L4T major version: r{major}")

    repo_root = Path(__file__).resolve().parent.parent
    sourceinfo_dir = repo_root / "sourceinfo"
    gitrepos_path = sourceinfo_dir / f"r{version}-gitrepos.json"
    gitrepos = json.loads(gitrepos_path.read_text())

    repo_key, since = KERNEL_REPOS[major]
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

        sha_to_cves, affected_cves = load_vulns_index(vulns_dir, parse_ver(kver))
        matched = scan_repo(repo_dir, rev, since, sha_to_cves, affected_cves)

    out_path = sourceinfo_dir / f"r{version}-kernel-vulns.json"
    cves = {}
    for cve, info in sorted(matched.items()):
        entry: dict[str, str] = {"commit": info["commit"]}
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
