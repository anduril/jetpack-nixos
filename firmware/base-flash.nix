# The stock `flash.sh --no-flash` run for base-coldboot.nix and base-rcm.nix.
# It uses stubbed or original leaf images. The tegraflash calls are recorded and
# checked against tegraflash-model.nix and tegraflash-audit.py.
{ lib, pkgs, runCommand, writeText, cfg, jetpack, variant, key, mode, flashMode, setup ? "", collect, extraArgs ? { } }:
let
  model = writeText "tegraflash-model.json" (builtins.toJSON (import ./tegraflash-model.nix {
    inherit lib jetpack mode variant;
    signing = import ../pkgs/l4t-sign/flash-args.nix { inherit lib; } {
      inherit pkgs;
      flash-tools = jetpack.l4tFlashTools;
      ratchetBlob = null;
      inherit (jetpack) chipId;
      inherit (cfg.flashScriptOverrides) flashArgs;
      inherit (cfg.firmware.secureBoot) pkcFile sbkFile;
    };
  }));
in
runCommand "nv-${mode}-${cfg.name}-${key}${jetpack.l4tMajorMinorPatchVersion}"
  (cfg.firmware.secureBoot.derivationAttrs // { passthru.tegraflashModel = model; })
  (jetpack.mkFlashScript jetpack.l4tFlashTools ({
    uefi-firmware = null;
    tosImage = null;
    eksFile = null;
    dtbsDir = null;
    flashCommands = ''
      ${cfg.firmware.secureBoot.preSignCommands pkgs}
      mkdir -p $out/images $out/overlaySet $out/dce $out/inputs
      mv bootloader/tegraflash.py bootloader/tegraflash_real.py
      [[ $(head -c2 bootloader/tegraflash_real.py) = '#!' ]]
      { head -n1 bootloader/tegraflash_real.py; tail -n +2 ${./tegraflash-record.py}; } > bootloader/tegraflash.py
      chmod +x bootloader/tegraflash.py
      export TEGRAFLASH_RECORD=$TMPDIR/tegraflash.jsonl
      ${setup}
      ${lib.concatStringsSep " " [
        "BOARDID=${variant.boardid}"
        "BOARDSKU=${variant.boardsku}"
        "FAB=${variant.fab}"
        "BOARDREV=${variant.boardrev}"
        "FUSELEVEL=${variant.fuselevel}"
        "CHIPREV=${variant.chiprev}"
        (lib.optionalString (variant.chipsku != null) "CHIP_SKU=${variant.chipsku}")
        (lib.optionalString (variant.ramcode != null) "RAMCODE=${variant.ramcode}")
        "./flash.sh"
        (lib.optionalString (cfg.flashScriptOverrides.partitionTemplate != null) "-c flash.xml")
        "--no-root-check"
        "--no-flash"
        flashMode
        "--debug" # keeps tegraflash's work dir (--keep)
        (builtins.toString cfg.flashScriptOverrides.flashArgs)
      ]} 2>&1 | sed -E "s/[0-9a-fA-F]{32,}/<redacted>/g"
      # tegraflash's work dirs, sign pass first; the audit also writes
      # overlaySet/, dce/ and ramcode from the sign pass's argv.
      python3 ${./tegraflash-audit.py} ${model} $TEGRAFLASH_RECORD $out > $TMPDIR/workdirs
      read -r work < $TMPDIR/workdirs

    '' + collect;
  } // extraArgs))
