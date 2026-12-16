{ stdenv
, l4tMajorMinorPatchVersion
, gitRepos
, lib
, l4tAtLeast
, l4tOlder
, openssl
, dtc
, buildPackages
, pkg-config
, socType ? if lib.versions.major l4tMajorMinorPatchVersion == "35" then "t194"
  else if lib.versions.major l4tMajorMinorPatchVersion == "36" then "t234"
  else if lib.versions.major l4tMajorMinorPatchVersion == "39" then "t264"
  else throw "Unknown SoC type"
}:
stdenv.mkDerivation (finalAttrs:
let
  socSpecialization = gitRepos ? "tegra/optee-src/atf_${finalAttrs.socType}";
  src = if socSpecialization then gitRepos."tegra/optee-src/atf_${finalAttrs.socType}" else gitRepos."tegra/optee-src/atf";
  srcDir = if (l4tAtLeast "38") then "arm-trusted-firmware.${finalAttrs.socType}" else "arm-trusted-firmware";
in
{
  pname = "arm-trusted-firmware";
  version = l4tMajorMinorPatchVersion;

  inherit src;

  NIX_CFLAGS_COMPILE = lib.optionalString (lib.versionAtLeast stdenv.cc.version "16") "-Wno-error=unused-but-set-variable";

  inherit socType;

  # openssl is used to build fiptool
  buildInputs = lib.optionals (l4tAtLeast "38") [ openssl ];
  nativeBuildInputs = lib.optionals (l4tAtLeast "38") [ dtc openssl buildPackages.stdenv.cc pkg-config ];

  strictDeps = true;
  enableParallelBuilding = true;

  makeFlags = [
    "-C ${srcDir}"
    "BUILD_BASE=$(PWD)/build"
    "CROSS_COMPILE=${stdenv.cc.targetPrefix}"
    "DEBUG=0"
    "LOG_LEVEL=20"
    "PLAT=tegra"
    "TARGET_SOC=${finalAttrs.socType}"
    "V=0"
    "OPENSSL_DIR=${lib.getLib buildPackages.openssl}"
  ] ++ lib.optionals (finalAttrs.socType == "t194" || finalAttrs.socType == "t234") [
    "SPD=opteed"
  ] ++ lib.optionals (finalAttrs.socType == "t264") [
    "ARM_ARCH_MINOR=6"
    "CTX_INCLUDE_EL2_REGS=1"
    "SPD=spmd"
    "SP_LAYOUT_FILE=${src}/${srcDir}/secure_partition/sp_layout.json"
  ] ++ lib.optionals (l4tAtLeast "36" && finalAttrs.socType == "t234") [
    "BRANCH_PROTECTION=3"
    "ARM_ARCH_MINOR=3"
  ] ++ lib.optionals (l4tOlder "39") [
    # binutils 2.39 regression
    # `warning: /build/source/build/rk3399/release/bl31/bl31.elf has a LOAD segment with RWX permissions`
    # See also: https://developer.trustedfirmware.org/T996
    "LDFLAGS=-no-warn-rwx-segments"
  ] ++ lib.optionals (l4tAtLeast "39" && finalAttrs.socType == "t234") [
    # Make the new toolchain guessing (from 2.11+) happy
    "CC=${stdenv.cc.targetPrefix}cc"
    "LD=${stdenv.cc.targetPrefix}cc"
    "AS=${stdenv.cc.targetPrefix}cc"
    "OC=${stdenv.cc.targetPrefix}objcopy"
    "OD=${stdenv.cc.targetPrefix}objdump"
  ] ++ lib.optionals (l4tAtLeast "39" && finalAttrs.socType == "t234") [
    # NVIDIA's platform_t234.mk sets these Cortex-A78AE errata flags in 36.x.
    # It does not set them in 39.x. The workarounds are still in
    # lib/cpus/aarch64/cortex_a78_ae.S. Without 2466780, KVM guests that use
    # pointer authentication crash on Orin.
    # See https://github.com/anduril/jetpack-nixos/issues/611
    "ERRATA_A78_AE_2466780=1"
    "ERRATA_A78_AE_2743093=1"
    "ERRATA_A78_AE_2743229=1"
    "ERRATA_A78_AE_2855379=1"
  ];

  buildFlags = [ "all" ] ++ lib.optional (l4tAtLeast "38") "fiptool";

  installPhase = ''
    runHook preInstall

    mkdir -p $out
    cp ./build/tegra/${finalAttrs.socType}/release/bl31.bin $out/bl31.bin

    ${lib.optionalString socSpecialization ''
      # From public sources, see instructions in nvidia-jetson-optee-source.tbz2
      dtc -I dts -O dtb -o nvidia-${finalAttrs.socType}.dtb ${srcDir}/fdts/nvidia-${finalAttrs.socType}.dts
      ${srcDir}/tools/fiptool/fiptool create --soc-fw $out/bl31.bin --soc-fw-config nvidia-${finalAttrs.socType}.dtb $out/bl31.fip
    ''}


    runHook postInstall
  '';

  meta.platforms = [ "aarch64-linux" ];
})
