# TODO(jared): Get rid of usage of `callPackages` where possible so we can take
# advantage of scope's `self.callPackage` (callPackages does not exist under
# `self`).

{ jetpackMajorMinorPatchVersion
, l4tMajorMinorPatchVersion
, cudaMajorMinorPatchVersion
, cudaDriverMajorMinorVersion
, bspHash
, bspPatches ? [ ]
, bspPrePatch ? ""
, bspPostPatch ? ""
}:
final: _:
let
  inherit (final.lib)
    attrValues
    callPackagesWith
    concatMapAttrsStringSep
    filter
    makeScope
    mapAttrsToList
    packagesFromDirectoryRecursive
    versionAtLeast
    versionOlder
    versions
    warnOnInstantiate
    ;

  cudaMajorMinorVersion = versions.majorMinor cudaMajorMinorPatchVersion;

  l4tMajorVersion = versions.major l4tMajorMinorPatchVersion;

  l4tAtLeast = versionAtLeast l4tMajorMinorPatchVersion;
  l4tOlder = versionOlder l4tMajorMinorPatchVersion;

  sourceInfo = import ./sourceinfo {
    inherit l4tMajorMinorPatchVersion;
    inherit (final) lib fetchurl fetchgit;
  };

  releaseDirectory = if l4tMajorMinorPatchVersion == "36.5.2" then "releases" else "release";
  bspUrl =
    "https://developer.download.nvidia.com/embedded/L4T/r${versions.major l4tMajorMinorPatchVersion}_Release_v${versions.minor l4tMajorMinorPatchVersion}.${versions.patch l4tMajorMinorPatchVersion}/${releaseDirectory}/Jetson_Linux_R${l4tMajorMinorPatchVersion}_aarch64.tbz2";

  kernelArgs = final.lib.optionalAttrs (l4tOlder "38" && versionAtLeast final.lib.trivial.release "26.11") {
    buildLinux = final.callPackage (final.path + "/pkgs/os-specific/linux/kernel/generic.nix") {
      callPackage = path: args:
        let package = final.callPackage path args;
        in if baseNameOf (toString path) == "build.nix" then
          kernelArgs: (package kernelArgs).overrideAttrs (old: {
            patches = map
              (patch:
                if final.lib.hasSuffix "randstruct-provide-seed-5.19.patch" (toString patch)
                then ./pkgs/kernels/randstruct-provide-seed.patch
                else patch)
              old.patches;
          })
        else package;
    };
  };
in
makeScope final.newScope (self: {
  inherit (sourceInfo) debs gitRepos kernelVulnsMatch;
  inherit jetpackMajorMinorPatchVersion l4tMajorMinorPatchVersion cudaMajorMinorVersion cudaDriverMajorMinorVersion;
  inherit l4tAtLeast l4tOlder;
  # GPU driver userspace for JP5, JP6, and Orin JP7. A package set for a particular
  # SoC is selected with `nixpkgsArgsFor`, which the NixOS module also uses: it sets
  # `gpuDriver` (openrm on Thor) and, for packages that need to know which SoC they
  # target (e.g. by `chipId`), `socType` and `chipId`. An unselected package set
  # has no SoC.
  gpuDriver = "nvgpu";

  # Use the spliced package set so nativeBuildInputs such as python3 and
  # nukeReferences resolve to build-platform packages when cross compiling.
  callPackages = callPackagesWith (final.__splicedPackages // self);

  # Present as a compatibility shim for packages which rely on `cudaPackages` to ensure they are able to draw from
  # a package set of the correct version.
  # Currently, these are:
  # - pkgs/samples
  # - pkgs/jetson-benchmarks
  # - pkgs/buildFromDebs.nix
  # This list should not grow.
  cudaPackages = final.lib.recurseIntoAttrs final.${final._cuda.lib.mkVersionedName "cudaPackages" cudaMajorMinorVersion};

  bspSrc = final.applyPatches {
    src = final.runCommand "l4t-unpacked"
      {
        # https://developer.nvidia.com/embedded/jetson-linux-archive
        # https://repo.download.nvidia.com/jetson/
        src = final.fetchurl {
          url = bspUrl;
          hash = bspHash;
        };
        nativeBuildInputs = [ final.buildPackages.bzip2 ];
      } ''
      bzip2 -d -c $src | tar xf -
      mv Linux_for_Tegra $out
    '';
    patches = bspPatches;
    prePatch = bspPrePatch;
    postPatch = bspPostPatch;
  };

  # Here for convenience, to see what is in upstream Jetpack
  unpackedDebs = final.runCommand "unpackedDebs-${l4tMajorMinorPatchVersion}" { nativeBuildInputs = [ final.buildPackages.dpkg ]; } ''
    mkdir -p $out
    ${concatMapAttrsStringSep "\n" (repo: debs: (concatMapAttrsStringSep "\n" (n: p: "echo Unpacking ${n}; mkdir -p $out/${n}; dpkg --fsys-tarfile ${p.src} | tar -xf - -C $out/${n}") debs)) self.debs}
  '';

  # Also just for convenience,
  unpackedDebsFilenames = final.runCommand "unpackedDebsFilenames-${l4tMajorMinorPatchVersion}" { nativeBuildInputs = [ final.buildPackages.dpkg ]; } ''
    mkdir -p $out
    ${concatMapAttrsStringSep "\n" (repo: debs: (concatMapAttrsStringSep "\n" (n: p: "echo Extracting file list from ${n}; dpkg --fsys-tarfile ${p.src} | tar --list > $out/${n}") debs)) self.debs}
  '';

  unpackedGitRepos = final.runCommand "unpackedGitRepos-${l4tMajorMinorPatchVersion}" { } (
    mapAttrsToList
      (relpath: repo: ''
        mkdir -p $out/${relpath}
        cp --no-preserve=all -r ${repo}/. $out/${relpath}
      '')
      self.gitRepos
  );

  # Nicely, for JetPack 5 and 6, the t194 and t234 packages are currently
  # identical, so we just use t194. No guarantee that will stay the same in
  # the future, so we should consider choosing the right package set based
  # on the SoC.
  defaultSomDebRepo = if l4tAtLeast "38" then "som" else "t234";

  buildFromDebs = self.callPackage ./pkgs/buildFromDebs.nix { };

  debsForSourcePackage = srcPackageName: filter (pkg: (pkg.source or "") == srcPackageName) (attrValues self.debs.common);

  dlopenOverride = final.callPackage ./pkgs/dlopen-override { };

  # Standalone OP-TEE host tools are independent of machine firmware configuration.
  genEkb = self.callPackage ./pkgs/optee/host-tools/gen-ekb.nix { };
  ftpmManufacturingTools = self.callPackage ./pkgs/optee/host-tools/ftpmManufacturingTools.nix { };

  # Unconfigured flashing tools and OTA helpers, for use outside a NixOS
  # configuration (e.g. recovery tooling). `config.hardware.nvidia-jetpack.firmwarePkgs`
  # builds its own from the same recipes, configured for a particular machine.
  flash-tools = self.callPackage ./pkgs/flash-tools { };
  otaUtils = self.callPackage ./pkgs/ota-utils { };

  # Allows automation of Orin AGX devkit
  board-automation = self.callPackage ./pkgs/board-automation { };

  # Allows automation of Xavier AGX devkit
  python-jetson = final.python3Packages.callPackage ./pkgs/python-jetson { };

  tegra-eeprom-tool = final.callPackage ./pkgs/tegra-eeprom-tool { };
  tegra-eeprom-tool-static = final.pkgsStatic.callPackage ./pkgs/tegra-eeprom-tool { };

  patchgpt = self.callPackage ./pkgs/patchgpt { };
  patchfv = self.callPackage ./pkgs/patchfv { };
  diffblocks = self.callPackage ./pkgs/diffblocks { };

  # The per-closure wrapper lives in device-pkgs/default.nix as `jetson-util`.
  jetson-util-unwrapped = self.callPackage ./pkgs/jetson-util { };

  samples = makeScope self.newScope (finalSamples: {
    callPackages = callPackagesWith (self // finalSamples);
    recurseForDerivations = true;
  } // packagesFromDirectoryRecursive {
    directory = ./pkgs/samples;
    inherit (finalSamples) callPackage;
  });

  tests = final.lib.recurseIntoAttrs (self.callPackages ./pkgs/tests { });

  kernelPackagesOverlay = final: _:
    if self.l4tAtLeast "36" then {
      devicetree = final.callPackage ./pkgs/kernels/r${l4tMajorVersion}/devicetree.nix { inherit (self) bspSrc gitRepos l4tMajorMinorPatchVersion; };
      nvidia-oot-modules = final.callPackage ./pkgs/kernels/r${l4tMajorVersion}/oot-modules.nix { inherit (self) bspSrc gitRepos l4tMajorMinorPatchVersion; };
    } else {
      nvidia-display-driver = final.callPackage ./pkgs/kernels/r${l4tMajorVersion}/display-driver.nix { inherit (self) gitRepos l4tMajorMinorPatchVersion; };
    };

  withKernelVulns = kernel:
    if sourceInfo.kernelVulns == { } then
      kernel
    else
      kernel.overrideAttrs (_finalAttrs: prevAttrs: {
        meta = (prevAttrs.meta or { }) // {
          vulns = (prevAttrs.meta.vulns or { })
            // final.lib.optionalAttrs (final.lib ? vulns) (
            final.lib.mapAttrs
              (_cve: info: {
                analysis = {
                  justification = final.lib.vulns.justification.codeNotPresent info.detail;
                  state = final.lib.vulns.state.resolved;
                };
              })
              sourceInfo.kernelVulns
          );
        };
      });

  kernel = self.withKernelVulns (self.callPackage ./pkgs/kernels/r${l4tMajorVersion} ({ kernelPatches = [ ]; } // kernelArgs));
  kernelPackages = final.linuxPackagesFor self.kernel;

  rtkernel = self.withKernelVulns (self.callPackage ./pkgs/kernels/r${l4tMajorVersion} ({ kernelPatches = [ ]; realtime = true; } // kernelArgs));
  rtkernelPackages = final.linuxPackagesFor self.rtkernel;

  nxJetsonBenchmarks = self.callPackage ./pkgs/jetson-benchmarks {
    targetSom = "nx";
  };
  xavierAgxJetsonBenchmarks = self.callPackage ./pkgs/jetson-benchmarks {
    targetSom = "xavier-agx";
  };
  orinAgxJetsonBenchmarks = self.callPackage ./pkgs/jetson-benchmarks {
    targetSom = "orin-agx";
  };

  flashFromDevice = self.callPackage ./pkgs/flash-from-device { };

  l4tCsv = self.callPackage ./pkgs/containers/l4t-csv.nix { };
  genL4tJson = self.callPackage ./pkgs/containers/genL4tJson.nix { };
  containerDeps = self.callPackage ./pkgs/containers/deps.nix { };
  nvidia-ctk = warnOnInstantiate "nvidia-jetpack.nvidia-ctk has been removed, use pkgs.nvidia-container-toolkit" final.nvidia-container-toolkit;

  mkBoardSpec = self.callPackage ./pkgs/board-spec.nix;

  # TODO(jared): deprecate this
  devicePkgsFromNixosConfig = config: config.system.build.jetsonDevicePkgs;

  # Make visible for Hydra
  recurseForDerivations = true;
}
  # Add the L4T packages
  # NOTE: Since this is adding packages to the top-level, and callPackage's auto args functionality draws from that
  # attribute set, we cannot use self.callPackages because we would end up with infinite recursion.
  # Use import, not final.callPackages, so that .override on an L4T package changes the arguments of its own file.
  // import ./pkgs/l4t {
  inherit (final) egl-wayland lib;
  inherit self l4tAtLeast l4tOlder;
}
)
