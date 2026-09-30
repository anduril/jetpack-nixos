{ lib
, pkgs
, runCommand
, cfg
, flash-tools
, mkFlashScript
, mkFlashScriptArgs ? { }
}:

let
  variant =
    if builtins.length cfg.firmware.variants != 1
    then throw "mkFlashCmdScript requires exactly one Jetson variant set in hardware.nvidia-jetson.firmware.variants"
    else builtins.elemAt cfg.firmware.variants 0;
  boardSpec = pkgs.nvidia-jetpack.mkBoardSpec {
    firmwareVariant = variant;
  };
in
runCommand "flash-tools-flashcmd"
{
  # Needed for signing
  inherit (cfg.firmware.secureBoot) requiredSystemFeatures;
} ''
  set -a
  source ${boardSpec}
  set +a

  ${cfg.firmware.secureBoot.preSignCommands pkgs}

  ${mkFlashScript flash-tools (mkFlashScriptArgs // { flashArgs = [ "--no-root-check" "--no-flash" ] ++ (mkFlashScriptArgs.flashArgs or cfg.flashScriptOverrides.flashArgs); }) }

  cp -r ./ $out
''
