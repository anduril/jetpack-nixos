{ applyPatches
, bspSrc
, buildPackages
, gitRepos
, kernel
, l4tMajorMinorPatchVersion
, lib
, runCommand
, stdenv
, ...
}:
let
  mkCopyProjectCommand = name: project: ''
    mkdir -p "$out/${name}"
    cp --no-preserve=all -vr "${project}"/. "$out/${name}"
  '';

  l4t-oot-projects = {
    inherit (gitRepos) hwpm nvgpu nvdisplay;
    unifiedgpudisp = applyPatches {
      name = "unifiedgpudisp";
      src = gitRepos.unifiedgpudisp;
      patches = [
        # Backported from open-gpu-kernel-modules 620.70.06.
        ./0001-nvidia-put-the-clk-taken-in-nv_pci_tegra_boost_clock.patch
      ];
    };
    nvidia-oot = applyPatches {
      name = "nvidia-oot";
      src = gitRepos.nvidia-oot;
      patches = [
        ./0001-Fix-conftest-use-with-gcc15.patch
        ./0001-capture-isp-retry-ivc-notify-during-probe.patch
        ./0001-crypto-tegra-Disable-softirqs-before-finalizing-requ.patch
        ./0001-Lower-priority-of-tegra-se-crypto.patch
        # Some boards hit QSPI_DMA_TIMEOUT's flat 1s limit on large transfers.
        # Scale the timeout to the transfer's size and negotiated speed.
        ./0002-spi-tegra210-quad-scale-xfer-completion-timeout-to-.patch
      ];
    };
    nvethernetrm = applyPatches {
      name = "nvethernetrm";
      src = gitRepos.nvethernetrm;
      # Some directories in the git repo are RO.
      # This works for L4T b/c they use different output directory
      postPatch = ''
        chmod -R u+w osi
      '';
    };
  };

  l4t-oot-modules-sources = runCommand "l4t-oot-sources" { }
    (
      # Copy the Makefile
      ''
        mkdir -p "$out"
        cp "${bspSrc}/source/Makefile" "$out/Makefile"
        cp "${bspSrc}/source/kernel_src_build_env.sh" "$out/kernel_src_build_env.sh"
      ''
      # copy the projects
      + lib.strings.concatMapAttrsStringSep "\n" mkCopyProjectCommand l4t-oot-projects
      # See bspSrc/source/source_sync.sh symlink at end of file
      + ''
        ln -vsrf "$out/nvethernetrm" "$out/nvidia-oot/drivers/net/ethernet/nvidia/nvethernet/nvethernetrm"

        # Restore executable permissions dropped by "cp --no-preserve=all".
        # Otherwise, BTF generation fails when enabled.
        chmod +x "$out"/{nvdisplay,unifiedgpudisp}/kernel-open/pahole.sh
      ''
    );
in
stdenv.mkDerivation (finalAttrs: {
  __structuredAttrs = true;
  strictDeps = true;

  pname = "l4t-oot-modules";
  version = "${l4tMajorMinorPatchVersion}";
  src = l4t-oot-modules-sources;

  inherit kernel;

  nativeBuildInputs = finalAttrs.kernel.moduleBuildDependencies;
  depsBuildBuild = [ buildPackages.stdenv.cc ];

  # See bspSrc/source/Makefile
  makeFlags = finalAttrs.kernel.makeFlags ++ [
    "KERNEL_HEADERS=${finalAttrs.kernel.dev}/lib/modules/${finalAttrs.kernel.modDirVersion}/source"
    "KERNEL_OUTPUT=${finalAttrs.kernel.dev}/lib/modules/${finalAttrs.kernel.modDirVersion}/build"
    "INSTALL_MOD_PATH=$(out)"
    # Maybe TODO: get these from kernel_src_build_env.sh directly
    "kernel_name=noble"
    "system_type=l4t"
  ];

  postInstall = ''
    mkdir -p $dev
    cat **/Module.symvers > $dev/Module.symvers

    mkdir -p $dev/include/nvidia
    cp -r out/nvidia-conftest/nvidia/* $dev/include/nvidia/
  '';

  outputs = [
    "out"
    "dev"
  ];

  # # GCC 14.2 seems confused about DRM_MODESET_LOCK_ALL_BEGIN/DRM_MODESET_LOCK_ALL_END in nvdisplay/kernel-open/nvidia-drm/nvidia-drm-drv.c:1344
  # extraMakeFlags = [ "KCFLAGS=-Wno-error=unused-label" ];

  buildFlags = [ "modules" ];
  installTargets = [ "modules_install" ];
})
