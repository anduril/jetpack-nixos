# signedFirmware: Assembles $out/<variant key>/{flash.idx, files}, as
# `flash.sh --sign` leaves them, without the monolithic run.
{ lib, runCommand, cfg, jetpack, defaultColdboot, common, variantsList }:
let
  flash-tools = jetpack.l4tFlashTools;
in
runCommand "signed-${cfg.name}-${jetpack.l4tMajorMinorPatchVersion}" { } (''
  socFamily=${jetpack.socFamily}
  bupGen=${flash-tools}/bootloader/l4t_bup_gen.func
  release=${jetpack.bspSrc}/nv_tegra/nv_tegra_release
  source ${./signed-firmware.sh}
'' + lib.concatMapStrings
  (v: ''
    variant ${v.key} ${v.reference} ${defaultColdboot} ${v.commonOpMode} ${lib.escapeShellArgs (lib.mapAttrsToList (partition: leaf: "${partition}=${leaf}") (common // v.leaves))}
  '')
  variantsList)
