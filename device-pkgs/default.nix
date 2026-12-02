# These come from the device's nixos module arguments, so `pkgs` is actually an
# aarch64 hostPlatform packaget-set.
{ config, pkgs, ... }:

# These must be filled in by a `callPackage` from an x86_64 hostPlatform
# package-set to satisfy being able to run nvidia's prebuilt binaries on an
# x86-compatible platform.
{ lib
, dtc
, gcc
, libusb1
, nvidia-jetpack
, writeShellApplication
, runCommand
, buildPackages
, writeText
, deviceTree
, tio
, expect
}:

let
  cfg = config.hardware.nvidia-jetpack;

  # We need to grab some packages from the device's configured firmware package set.
  inherit (cfg.firmwarePkgs)
    chipId
    flashInitrd
    mkFlashScript
    l4tMajorMinorPatchVersion
    l4tAtLeast
    ;

  jetpackAtLeast = lib.versionAtLeast cfg.majorVersion;
  jetpackOlder = lib.versionOlder cfg.majorVersion;

  # This produces a script where we have already called the ./flash.sh script
  # with `--no-flash` and produced a file under bootloader/flashcmd.txt.
  # This requires setting various BOARD* environment variables to the exact
  # board being flashed. These are set by the firmware.variants option.
  #
  # The output of this should be something we can take anywhere and doesn't
  # require any additional signing or other dynamic behavior
  mkFlashCmdScript = args: import ./flashcmd-script.nix {
    inherit lib;
    inherit gcc dtc;
    flash-tools = nvidia-jetpack.flash-tools-flashcmd.override {
      inherit mkFlashScript;
      mkFlashScriptArgs = args;
    };
  };

  # Inside a Nix derivation (sandboxed), call the flash.sh scripts and others
  # to produce a flashcmd.txt that will be run directly. This removes most of
  # the dynamism available to the flash script and requires specifying many
  # more environment variables which are normally autodetected.
  # "flashcmd": one variant, flashcmd.txt prepared in the sandbox.
  # "dynamic": flash.sh on the flashing host, which detects the variant.
  flashBackend = if builtins.length cfg.firmware.variants == 1 then "flashcmd" else "dynamic";

  # With either produce a standard flash script, which does variant detection,
  # or if there is only a single variant, will produce a script specialized to
  # that particular variant.
  mkFlashScriptAuto = if flashBackend == "flashcmd" then mkFlashCmdScript else (mkFlashScript nvidia-jetpack.flash-tools);

  # Generate a flash script using the built configuration options set in a NixOS configuration
  legacyFlashScript = writeShellApplication {
    name = "flash-${cfg.name}";
    text = (mkFlashScriptAuto { });
    meta.platforms = [ "x86_64-linux" ];
  };

  # The RCM kernel and boot.img must be signed with the UEFI db key whenever
  # the temporary UEFI will enforce secure boot, which is true whenever we
  # enable secure boot
  rcmSigningEnabled =
    cfg.firmware.secureBoot.pkcFile != null
    || cfg.firmware.uefi.secureBoot.enrollDefaultKeys;

  # With decomposedFirmware, every variant has a prepared RCM bundle, whichever
  # flashBackend; the script detects the board when there are several.
  rcmBackend = if cfg.firmware.decomposedFirmware.enable then "bundle" else flashBackend;

  mkRcm = { kernel, initrd, kernelCmdline, additionalDtbOverlays ? cfg.flashScriptOverrides.additionalDtbOverlays }:
    cfg.firmwarePkgs.decomposed.mkRcm {
      inherit kernel initrd additionalDtbOverlays;
      cmdline = kernelCmdline;
      tegrarcm = "${nvidia-jetpack.flash-tools}/bootloader/tegrarcm_v2";
      tegrahost = "${nvidia-jetpack.flash-tools}/bootloader/tegrahost_v2";
    };

  rcmFlashScriptArgs =
    { kernel
    , initrd
    , kernelCmdline
    , additionalDtbOverlays ? cfg.flashScriptOverrides.additionalDtbOverlays
    }:
    {
      inherit additionalDtbOverlays;
      preFlashCommands = ''
        cp ${kernel} kernel/Image
        cp ${initrd} bootloader/l4t_initrd.img

        export CMDLINE="${kernelCmdline}"
        export INITRD_IN_BOOTIMG="yes"
      '' + lib.optionalString rcmSigningEnabled ''
        # If secure boot is enabled, nvidia requires the kernel to be signed
        (
          ${cfg.firmware.secureBoot.preSignCommands buildPackages}
          # See l4t_uefi_sign_image.sh from BSP, or tools/README_uefi_secureboot.txt
          # This is not good
          bash ./l4t_uefi_sign_image.sh \
            --image ./kernel/Image \
            --cert ${lib.escapeShellArg "${cfg.firmware.uefi.secureBoot.signer.cert}"} \
            --key ${lib.escapeShellArg "${cfg.firmware.uefi.secureBoot.signer.key}"} \
            --mode nosplit
        )
      '';

      flashArgs =
        [ "--rcm-boot" ]
        # JetPack 7 wants to rebuild system.img with rootfs by default, we don't want that
        ++ lib.optional (jetpackAtLeast "7") "-r"
        # A little jank, but don't have the flash script itself actually flash, just produce the flashcmd.txt file
        # We need to sign the boot.img file afterwards in this script
        ++ lib.optional rcmSigningEnabled "--no-flash"
        ++ cfg.flashScriptOverrides.flashArgs;

      postFlashCommands = lib.optionalString rcmSigningEnabled ''
        (
          # If secure boot is enabled, the boot.img needs to be signed.
          cd bootloader
          ${cfg.firmware.secureBoot.preSignCommands buildPackages}
          # See l4t_uefi_sign_image.sh from BSP, or tools/README_uefi_secureboot.txt
          bash ../l4t_uefi_sign_image.sh \
            --image boot.img \
            --cert ${lib.escapeShellArg "${cfg.firmware.uefi.secureBoot.signer.cert}"} \
            --key ${lib.escapeShellArg "${cfg.firmware.uefi.secureBoot.signer.key}"} \
            --mode append
        )
      '' + lib.optionalString (flashBackend == "dynamic" && rcmSigningEnabled) ''
        (
          # Now execute flash
          echo "Flashing device now"
          cd bootloader; bash ./flashcmd.txt
        )
      '';
    };

  mkRcmBundleScript =
    { kernel
    , initrd
    , kernelCmdline
    , additionalDtbOverlays ? cfg.flashScriptOverrides.additionalDtbOverlays
    , bundleRoot ? null
    }:
    let
      rcm = mkRcm { inherit kernel initrd kernelCmdline additionalDtbOverlays; };
    in
    import ./rcmbundle-script.nix {
      inherit lib bundleRoot;
      inherit (rcm) rcmBundle;
      detect = cfg.firmwarePkgs.decomposed.mkRcmDetectVariant rcm.baseRcm;
      inherit (pkgs.nvidia-jetpack) socType chipId;
    };

  # Produces a script that boots a given kernel, initrd, and cmdline using the RCM boot method
  mkRcmBootScript = if rcmBackend == "bundle" then mkRcmBundleScript else
  request: mkFlashScriptAuto (rcmFlashScriptArgs request);

  # The RCM boot parts of mkRcmBootScript, and what flash.sh makes of the same
  # arguments (the reference, its bootloader/rcmboot_blob).
  rcmParts = request:
    let
      rcm = mkRcm request;
    in
    {
      inherit (rcm) baseRcm bootImg rcmBundle;
      reference = nvidia-jetpack.flash-tools-flashcmd.override {
        inherit mkFlashScript;
        mkFlashScriptArgs = rcmFlashScriptArgs request;
      };
    };

  # Produces a script which boots into this NixOS system via RCM mode
  rcmBoot = writeShellApplication ({
    name = "rcmboot-nixos";
    text = mkRcmBootScript {
      # See nixpkgs nixos/modules/system/activatation/top-level.nix for standard usage of these paths
      kernel = "${config.system.build.kernel}/${config.system.boot.loader.kernelFile}";
      initrd = "${config.system.build.initialRamdisk}/${config.system.boot.loader.initrdFile}";
      kernelCmdline = "init=${config.system.build.toplevel}/init ${toString config.boot.kernelParams}";
    };
    meta.platforms = [ "x86_64-linux" ];
  } // lib.optionalAttrs (rcmBackend == "bundle") {
    extraShellCheckFlags = [ "-x" ];
  });

  initrdFlash = import ./initrdflash-script.nix {
    inherit mkRcmBootScript config flashInitrd lib l4tMajorMinorPatchVersion writeText deviceTree tio expect;
  };

  # The dynamic flash.sh backend copies the kernel at runtime.
  initrdFlashScript =
    (writeShellApplication ({
      name = "initrd-flash-${cfg.name}";
      text = initrdFlash.initrdFlashScript;
      meta.platforms = [ "x86_64-linux" ];
    } // lib.optionalAttrs cfg.firmware.decomposedFirmware.enable {
      extraShellCheckFlags = [ "-x" ];
    })).overrideAttrs (prev: {
      disallowedReferences = lib.optionals (rcmBackend == "bundle") [
        config.system.build.kernel
        nvidia-jetpack.flash-tools
      ];
    } // lib.optionalAttrs cfg.firmware.decomposedFirmware.enable {
      # The measurements of the images its initrd flashes.
      buildCommand = prev.buildCommand + ''
        cp ${flashInitrd}/firmware-measurements.json "$out/firmware-measurements.json"
      '';
    });

  fuseScript = writeShellApplication {
    name = "fuse-${cfg.name}";
    text = import ./flash-script.nix {
      inherit lib l4tAtLeast;
      inherit (nvidia-jetpack) flash-tools socFamily;
      flashCommands = ''
        (
          if [ "''${JP_FUSE_PRESIGN:-}" = "1" ]; then
            true # Noop in case of empty commands.
            ${cfg.firmware.secureBoot.preSignCommands buildPackages}
          fi
          ./odmfuse.sh -i ${chipId} "$@" ${toString cfg.flashScriptOverrides.fuseArgs}
        )
      '';

      # Fuse script needs device tree files, which aren't already present for
      # non-devkit boards, so we need to get our built version of them
      dtbsDir = config.hardware.deviceTree.package;
    };
    meta.platforms = [ "x86_64-linux" ];
  };

  fskpFuseScript =
    assert lib.assertMsg (cfg.firmware.fskp.fuseBlob ? insecureClearText -> cfg.firmware.fskp.fuseBlob.insecureClearText) "Do not set fskp.fuseBlob.insecureClearText in order to use an encrypted blob";
    writeShellApplication {
      name = "fskp-fuse-${cfg.name}";
      # TODO Seems like we really should be pulling in flash-tools deps as follows:
      # runtimeInputs = flash-tools.passthru.flashDeps;
      text = import ./flash-script.nix {
        inherit lib l4tAtLeast;
        inherit (nvidia-jetpack) flash-tools socFamily;
        flashCommands = ''
          (
            # `convert.sh` needs the correct bsp root dir when using non-standard board config files.
            LDK_DIR="$(realpath .)"
            export LDK_DIR

            cd tools/flashtools/fuseburn
            ./fskp_fuseburn.py \
              --board-spec ${lib.escapeShellArg "${cfg.firmware.fskp.boardSpecFile}"} \
              -B ${lib.escapeShellArg "../../../${cfg.firmware.fskp.boardConfigFilename}"} \
              -c ${chipId} \
              ${if cfg.firmware.fskp.fuseBlob ? encrypted then
                lib.concatStringsSep " " [
                  "-k ${lib.escapeShellArg "${cfg.firmware.fskp.fuseBlob.encrypted.fskpKey}"}"
                  "-i ${lib.escapeShellArg "${cfg.firmware.fskp.fuseBlob.encrypted.selector}"}"
                ]
              else
                "--skipfskpkey"
              } \
              ${toString cfg.firmware.fskp.fuseArgs} \
              "$@"
          )
        '';
        dtbsDir = config.hardware.deviceTree.package;
      };
      # Board config file must be located in the BSP due to assumptions about relative paths and
      # sourcing other files from it.
      derivationArgs.postCheck = ''
        if ! [[ \
          -e "$(realpath ${lib.escapeShellArg "${nvidia-jetpack.flash-tools}/tools/flashtools/fuseburn/${cfg.firmware.fskp.boardSpecFile}"})" || \
          -e ${lib.escapeShellArg "${cfg.firmware.fskp.boardSpecFile}"} \
        ]]; then
          echo "ERROR: board spec file ${lib.escapeShellArg "${cfg.firmware.fskp.boardSpecFile}"} not found" >&2
          exit 1
        fi
        if ! [ -e "$(realpath ${lib.escapeShellArg "${nvidia-jetpack.flash-tools}/${cfg.firmware.fskp.boardConfigFilename}"})" ]; then
          echo "ERROR: board config file ${lib.escapeShellArg "${cfg.firmware.fskp.boardConfigFilename}"} not found relative to BSP root dir" >&2
          exit 1
        fi
      '';
      meta.platforms = [ "x86_64-linux" ];
    };

  # PKC combination hash that is to be fused into the `PublicKeyHash` fuse on boards that use the
  # combination hash, e.g., Thor. The output file contains the hash value in hex that you can copy
  # paste into `fuse.xml`.
  pkcListComboHash = runCommand "pkc-list-combo-hash.hex"
    { nativeBuildInputs = nvidia-jetpack.flash-tools.flashDeps; }
    ''
      cp -r ${nvidia-jetpack.flash-tools}/. .
      chmod -R u+w .

      ./bootloader/tegrasign_v3.py \
        --key ${lib.escapeShellArg "${cfg.firmware.secureBoot.pkcFile}"} \
        --pubkeyhash nv_combo.pcp nv_combo.pcps.hash \
        --sha sha512

      printf '0x%s\n' "$(xxd -p -c 64 nv_combo.pcps.hash)" > $out
    '';
in
{
  inherit initrdFlashScript legacyFlashScript fuseScript rcmBoot pkcListComboHash mkRcmBootScript;
  inherit (initrdFlash) mkInitrdRcmBootScript;
  flashScript = initrdFlashScript;
}
  // (lib.optionalAttrs cfg.firmware.fskp.enable { inherit fskpFuseScript; })
