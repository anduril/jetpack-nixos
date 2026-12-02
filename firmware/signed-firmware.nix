# signedFirmware@variant: $out/<variant key>/{flash.idx, files}, as `flash.sh
# --sign` leaves them. Each row links to our leaf for that partition, else to
# variant0's baseColdboot image in $out/.common if l4t_bup_gen's table marks it
# common to all boards, else to a copy of the variant's own; size and sha1 are
# rewritten and VER is restamped with the BSP build date.
# $out/.firmware-measurements.json: the predicted PCR 0 of each variant, from
# the images this build signed (signing is nondeterministic). A dotfile, so
# flash-from-device's variant glob skips it.
{ lib, buildPackages, runCommand, writeText, cfg, jetpack, defaultColdboot, common, variantsList }:
let
  flash-tools = jetpack.l4tFlashTools;
  variants = writeText "firmware-variants.json" (builtins.toJSON (lib.listToAttrs (map
    (v: lib.nameValuePair v.key {
      # The BUP board spec a capsule selects this variant's images by.
      boardSpec = v.spec;
      # The BUP update mode: 1 non-production, 2 production fuses.
      fuseMode = if v.fuselevel == "fuselevel_production" then 2 else 1;
    })
    variantsList)));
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
  variantsList + ''
  ${lib.getExe buildPackages.nvidia-jetpack.firmware-measurements} \
    ${lib.optionalString cfg.firmware.measurements.enforce "--enforce"} \
    ${jetpack.socType} $out ${variants} > $out/.firmware-measurements.json
'')
