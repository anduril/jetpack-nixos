{ lib, fetchurl, fetchgit, l4tMajorMinorPatchVersion }:

let
  debsJSON = lib.importJSON (./r${lib.versions.majorMinor l4tMajorMinorPatchVersion}-debs.json);
  baseURL = "https://repo.download.nvidia.com/jetson";
  repos = [ "t194" "t234" "common" ];

  fetchDeb = repo: pkg: fetchurl {
    url = "${baseURL}/${repo}/${pkg.filename}";
    sha256 = pkg.sha256;
  };
  debs = lib.mapAttrs (repo: pkgs: lib.mapAttrs (pkgname: pkg: pkg // { src = fetchDeb repo pkg; }) pkgs) debsJSON;

  gitJSON = lib.importJSON (./r${l4tMajorMinorPatchVersion}-gitrepos.json);
  gitRepos = lib.mapAttrs
    (relpath: info: fetchgit {
      inherit (info) url rev hash;
    })
    gitJSON;

  kernelVulnsFile = ./r${l4tMajorMinorPatchVersion}-kernel-vulns.json;
  kernelVulnsData =
    if builtins.pathExists kernelVulnsFile then
      lib.importJSON kernelVulnsFile
    else
      null;
  kernelVulnsMatch =
    kernelVulnsData != null
    && ((gitJSON.${kernelVulnsData.repo} or { }).rev or null) == kernelVulnsData.rev;
  kernelVulns = if kernelVulnsMatch then kernelVulnsData.cves else { };
in
{
  inherit debs gitRepos kernelVulns kernelVulnsMatch;
}
