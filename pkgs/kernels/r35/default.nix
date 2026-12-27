{ applyPatches
, lib
, fetchFromGitHub
, fetchpatch
, l4t-xusb-firmware
, realtime ? false
, kernelPatches ? [ ]
, structuredExtraConfig ? { }
, argsOverride ? { }
, buildLinux
, buildPackages
, gitRepos
, ...
}@args:

# NVIDIA's kernel builds include multiple git repositories outside the main
# kernel tree. NixOS expects all kernel source to be within a single source
# tree. OE4T's kernel already has this structure. So we can either reuse that
# structure, or reproduce it ourself below.

let
  # keys are strings referring to repos in sourceInfo, keys are relative paths to place into kernel src dir
  subtrees = (lib.flip lib.genAttrs (lib.removePrefix "kernel/") [
    "kernel/nvidia"
    "kernel/nvidia/drivers/net/ethernet/nvidia/nvethernet/nvethernetrm"
  ]) // (lib.flip lib.genAttrs (lib.removePrefix "hardware/") [
    "hardware/nvidia/platform/t19x/common"
    "hardware/nvidia/platform/t19x/galen-industrial/kernel-dts"
    "hardware/nvidia/platform/t19x/galen/kernel-dts"
    "hardware/nvidia/platform/t19x/jakku/kernel-dts"
    "hardware/nvidia/platform/t19x/mccoy/kernel-dts"
    "hardware/nvidia/platform/t23x/common/kernel-dts"
    "hardware/nvidia/platform/t23x/concord/kernel-dts"
    "hardware/nvidia/platform/t23x/p3768/kernel-dts"
    #"hardware/nvidia/platform/t23x/prometheus/kernel-dts"  # Only used for IGX
    "hardware/nvidia/platform/tegra/common"
    "hardware/nvidia/soc/t19x"
    "hardware/nvidia/soc/t23x"
    "hardware/nvidia/soc/tegra"
  ]) // {
    # Exception to the rules above
    "kernel/nvgpu" = "nvidia/nvgpu";
  };
in
(buildLinux (args // {
  # See Makefile in kernel source root for VERSION/PATCHLEVEL/SUBLEVEL. See realtime patch for rt version
  version = "5.10.216" + lib.optionalString realtime "-rt108";
  extraMeta.branch = "5.10";

  defconfig = "tegra_defconfig";

  # nixpkgs signs modules via kmodigest through `cmd_sign`. 5.10 calls it `mod_sign_cmd`.
  extraMakeFlags = (args.extraMakeFlags or [ ])
    ++ lib.optional (buildPackages ? kmodigest) "mod_sign_cmd=${lib.getExe buildPackages.kmodigest}";

  # https://github.com/NixOS/nixpkgs/pull/366004
  # introduced a breaking change that if a module is declared but it is not being used it will fail
  # if you try to suppress each of he errors e.g.
  # REISERFS_FS_SECURITY = lib.mkForce unset; within structuredExtraConfig
  # that list runs to a long 100+ modules so we go back to the previous default and ignore them
  ignoreConfigErrors = true;

  # disabling the dependency on the common-config would seem appropriate as we define our own defconfig
  # however, it seems that some of the settings for e.g. fw loading are only made available there.
  # TODO: a future task could be to set this, disable ignoreConfigErrors and add the needed modules to the
  # structuredExtraConfig below.
  #enableCommonConfig = false;

  # Using applyPatches here since it's not obvious how to append an extra
  # postPatch. This is not very efficient.
  src = applyPatches {
    src = gitRepos."kernel/kernel-5.10";

    prePatch = lib.concatStringsSep "\n" (lib.mapAttrsToList
      (treeName: outPath: ''
        echo "Copying ${treeName} to ./${outPath}"
        mkdir -p "./${outPath}"
        cp -r "${gitRepos.${treeName}}/." "./${outPath}"
        chmod +w -R "./${outPath}"
      '')
      subtrees);

    # Patches from OE4T which modify the build files to work with a single common kernel directory
    # Also includes some toolchain and random fixes
    patches = ./oe4t-patches.mbox;

    postPatch = ''
      # Remove device tree overlays with some incorrect "remote-endpoint" nodes.
      # They are strings, but should be phandles. Otherwise, it fails to compile
      rm \
        nvidia/platform/t19x/galen/kernel-dts/tegra194-p2822-camera-imx185-overlay.dts \
        nvidia/platform/t19x/galen/kernel-dts/tegra194-p2822-camera-dual-imx274-overlay.dts \
        nvidia/platform/t23x/concord/kernel-dts/tegra234-p3737-camera-imx185-overlay.dts \
        nvidia/platform/t23x/concord/kernel-dts/tegra234-p3737-camera-dual-imx274-overlay.dts

      sed -i -e '/imx185-overlay/d' -e '/imx274-overlay/d' \
        nvidia/platform/t19x/galen/kernel-dts/Makefile \
        nvidia/platform/t23x/concord/kernel-dts/Makefile

    '' + lib.optionalString realtime ''
      for p in $(find $PWD/rt-patches -name \*.patch -type f | sort); do
        echo "Applying $p"
        patch -s -p1 < $p
      done
    '';
  };
  autoModules = false;
  features = { }; # TODO: Why is this needed in nixpkgs master (but not NixOS 22.05)?

  # As of 22.11, only kernel configs supplied through kernelPatches
  # can override configs specified in the platforms
  kernelPatches = [
    # if USB_XHCI_TEGRA is built as module, the kernel won't build
    {
      name = "make-USB_XHCI_TEGRA-builtins";
      patch = null;
      extraConfig = ''
        USB_XHCI_TEGRA y
      '';
    }

    # Fix "FAILED: resolved symbol udp_sock"
    # This is caused by having multiple structs of the same name in the BTF output.
    # For example, `bpftool btf dump file vmlinux | grep "STRUCT 'udp_sock'"`
    #   [507] STRUCT 'file' size=256 vlen=22
    #   [121957] STRUCT 'file' size=256 vlen=22
    # Without this patch, resolve_btfids doesn't handle this case and
    # miscounts, leading to the failure. The underlying cause of why we have
    # multiple structs of the same name is still unresolved as of 2023-07-29
    {
      name = " tools/resolve_btfids: Warn when having multiple IDs for single type";
      patch = ./0001-tools-resolve_btfids-Warn-when-having-multiple-IDs-f.patch;
    }

    # Fix Ethernet "downshifting" (e.g.1000Base-T -> 100Base-T) with realtek
    # PHY used on Xavier NX
    {
      name = "net: phy: realtek: read actual speed on rtl8211f to detect downshift";
      patch = ./0002-net-phy-realtek-read-actual-speed-on-rtl8211f-to-det.patch;
    }

    # Lower priority of tegra-se crypto modules since they're slow and flaky
    {
      name = "Lower priority of tegra-se crypto";
      patch = ./0003-Lower-priority-of-tegra-se-crypto.patch;
    }

    {
      name = "kbuild: Also install dtbos in make dtbs_install";
      patch = ./0001-kbuild-Also-install-dtbos-in-make-dtbs_install.patch;
    }

    # JP5 counterpart of the JP6 nvidia-oot fix in PR #569 (c00066e).
    # Keep the PHC on its userspace-selected timescale across SIOCSHWTSTAMP.
    # Order matters: the getter and running-clock fix build on the first patch.
    {
      name = "nvethernet-skip-phc-update-if-no-config-change";
      patch = ./nvethernet-0001-skip-phc-update-if-no-config-change.patch;
    }
    {
      name = "nvethernet-add-SIOCGHWTSTAMP-support";
      patch = ./nvethernet-0002-add-SIOCGHWTSTAMP-support.patch;
    }
    {
      name = "nvethernet-dont-reseed-phc-when-already-running";
      patch = ./nvethernet-0003-dont-reseed-phc-when-already-running.patch;
    }

    # Some boards hit QSPI_DMA_TIMEOUT's flat limit on large transfers.
    # Scale the timeout to the transfer's size and negotiated speed.
    # Orin (t234) built-in driver.
    {
      name = "spi: tegra23x-qspi: scale xfer completion timeout to transfer size";
      patch = ./0004-spi-tegra23x-qspi-scale-xfer-completion-timeout-to-.patch;
    }
    # Same fix, Xavier (t194) spi_tegra210_qspi module.
    {
      name = "spi: tegra210-qspi: scale xfer completion timeout to transfer size";
      patch = ./0005-spi-tegra210-qspi-scale-xfer-completion-timeout-to-.patch;
    }
  ] ++ lib.optional (lib.versionAtLeast lib.trivial.release "26.11")
    (import ../tools-128bit-types.nix { inherit fetchpatch; })
  ++ lib.optional (buildPackages ? kmodigest) {
    name = "crypto: ecdsa - backport NIST verification for kmodigest";
    patch = ./ecdsa-kmodigest.mbox;
  }
  ++ kernelPatches;

  structuredExtraConfig = with lib.kernel; {
    #  MODPOST modules-only.symvers
    #ERROR: modpost: "xhci_hc_died" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_hub_status_data" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_enable_usb3_lpm_timeout" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_hub_control" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_get_rhub" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_urb_enqueue" [drivers/usb/host/xhci-tegra.ko] undefined!
    #ERROR: modpost: "xhci_irq" [drivers/usb/host/xhci-tegra.ko] undefined!
    #USB_XHCI_TEGRA = module;
    USB_XHCI_TEGRA = lib.mkForce yes;

    # stage-1 links /lib/firmware to the /nix/store path in the initramfs.
    # However, since it's builtin and not a module, that's too late, since
    # the kernel will have already tried loading!
    EXTRA_FIRMWARE_DIR = freeform "${l4t-xusb-firmware}/lib/firmware";
    EXTRA_FIRMWARE = freeform "nvidia/tegra194/xusb.bin";

    # Override the default CMA_SIZE_MBYTES=32M setting in common-config.nix with the default from tegra_defconfig
    # Otherwise, nvidia's driver craps out
    CMA_SIZE_MBYTES = lib.mkForce (freeform "64");

    ### So nat.service and firewall work ###
    NF_TABLES = module; # This one should probably be in common-config.nix
    # this NFT_NAT is not actually being set. when build with enableCommonConfig = false;
    # and not ignoreConfigErrors = true; it will fail with error about unused option
    # unused means that it wanted to set it as a module, but make oldconfig didn't ask it about that option,
    # so it didn't get a chance to set it.
    NFT_NAT = module;
    NFT_MASQ = module;
    NFT_REJECT = module;
    NFT_COMPAT = module;
    NFT_LOG = module;
    NFT_COUNTER = module;
    NF_CONNTRACK_MARK = yes;
    NFT_CT = module;
    NFT_LIMIT = module;
    NFT_FIB_INET = module;
    NFT_FIB_IPV4 = module;
    NFT_FIB_IPV6 = module;
    # IPv6 is enabled by default and without some of these `firewall.service` will explode.
    IP6_NF_MATCH_AH = module;
    IP6_NF_MATCH_EUI64 = module;
    IP6_NF_MATCH_FRAG = module;
    IP6_NF_MATCH_OPTS = module;
    IP6_NF_MATCH_HL = module;
    IP6_NF_MATCH_IPV6HEADER = module;
    IP6_NF_MATCH_MH = module;
    IP6_NF_MATCH_RPFILTER = module;
    IP6_NF_MATCH_RT = module;
    IP6_NF_MATCH_SRH = module;

    # Needed since mdadm stuff is currently unconditionally included in the initrd
    # This will hopefully get changed, see: https://github.com/NixOS/nixpkgs/pull/183314
    MD = yes;
    BLK_DEV_MD = module;
    MD_LINEAR = module;
    MD_RAID0 = module;
    MD_RAID1 = module;
    MD_RAID10 = module;
    MD_RAID456 = module;

    # Enable INFO_BTF and INFO_BTF_MODULES for consistency with Jetpack 6 and 7.
    # Resolves error when systemd checks for RestrictFileSystems support.
    # RestrictFileSystems appears to still not work due to bpf_link struct
    # mismatch with recent systemd versions.
    DEBUG_INFO_BTF = yes;
    DEBUG_INFO_BTF_MODULES = yes;

    MODULE_COMPRESS = lib.mkIf (buildPackages ? kmodigest) yes;

  } // (import ../common-arch.nix { inherit lib; })
  // (lib.optionalAttrs realtime {
    PREEMPT_VOLUNTARY = lib.mkForce no; # Disable the one set in common-config.nix
    # These are the options enabled/disabled by scripts/rt-patch.sh
    PREEMPT_RT = yes;
    DEBUG_PREEMPT = no;
    KVM = no;
    CPU_IDLE_TEGRA18X = no;
    CPU_FREQ_GOV_INTERACTIVE = no;
    CPU_FREQ_TIMES = no;
    FAIR_GROUP_SCHED = no;
  }) // structuredExtraConfig;

} // argsOverride)).overrideAttrs (old: lib.optionalAttrs (lib.versionAtLeast lib.trivial.release "26.11") {
  # nixpkgs 26.11 no longer runs `make prepare` serially; prepare0 then races nvmap's top-level build.
  postConfigure = (old.postConfigure or "") + ''
    make "''${makeFlags[@]}" prepare
  '';
})
