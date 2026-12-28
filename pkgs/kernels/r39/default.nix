{ lib
, applyPatches
, fetchpatch
, realtime ? false
, kernelPatches ? [ ]
, structuredExtraConfig ? { }
, argsOverride ? { }
, buildLinux
, gitRepos
, stdenv
, ...
}@args:
buildLinux (args // {
  # See Makefile in kernel source root for VERSION/PATCHLEVEL/SUBLEVEL.
  version = "6.8.12";
  extraMeta.branch = "6.8";

  defconfig = "defconfig";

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
  # enableCommonConfig = false;

  # Using applyPatches here since it's not obvious how to append an extra
  # postPatch. This is not very efficient.
  src = applyPatches {
    src = gitRepos."kernel/kernel-noble";
    postPatch = builtins.readFile ../fix-module-signing.sh;
  };
  autoModules = false;
  features = { }; # TODO: Why is this needed in nixpkgs master (but not NixOS 22.05)?

  extraMakeFlags = lib.optionals (lib.versionAtLeast stdenv.cc.version "16") [ "EXTRA_WARNINGS=-Wno-error=discarded-qualifiers" ];

  kernelPatches = [
    {
      name = "usb: host: Export xhci_irq";
      patch = ./0001-usb-host-Export-xhci_irq.patch;
    }
    {
      name = "Hack-to-select-VIDEOBUF2_DMA_CONTIG";
      patch = ./0002-Hack-to-select-VIDEOBUF2_DMA_CONTIG.patch;
    }
    {
      name = "usb: misc: onboard_usb_hub: Match only devices with a DT node";
      patch = ./onboard-usb-hub-match-dt-node.patch;
    }
    {
      name = "serial: amba-pl011: Match the 0x00051011 NVIDIA UART ID";
      patch = ./0003-serial-amba-pl011-Match-the-0x00051011-NVIDIA-UART-I.patch;
    }
  ] ++ lib.optional (lib.versionAtLeast lib.trivial.release "26.11")
    (import ../tools-128bit-types.nix { inherit fetchpatch; })
  ++ kernelPatches;

  structuredExtraConfig = with lib.kernel; {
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

    # search for "ip46tables" in nixpkgs and find all the -m options.
    # Enable the corresponding Kconfigs
    # TODO: nixpkgs should turn these on themselves.
    NETFILTER_XT_MATCH_PKTTYPE = module;
    NETFILTER_XT_MATCH_COMMENT = module;
    NETFILTER_XT_MATCH_CONNTRACK = module;
    NETFILTER_XT_MATCH_LIMIT = module;
    NETFILTER_XT_MATCH_MARK = module;
    NETFILTER_XT_MATCH_MULTIPORT = module;

    IP_NF_MATCH_RPFILTER = module;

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
    MD_LINEAR = module;
    MD_RAID0 = module;
    MD_RAID1 = module;
    MD_RAID10 = module;
    MD_RAID456 = module;

    # Needed for booting from USB
    USB_UAS = module;

    FW_LOADER_COMPRESS_XZ = yes;
    FW_LOADER_COMPRESS_ZSTD = yes;

    # Restore default LSM from security/Kconfig. Undoes Nvidia downstream changes.
    LSM = freeform "landlock,lockdown,yama,loadpin,safesetid,integrity,selinux,smack,tomoyo,apparmor,bpf";

    # drivers/media/platform/tegra/camera/vi/channel.c from
    # linux-oot-modules has ifdefs for
    # CONFIG_VIDEOBUF2_DMA_CONTIG, but actually requires it to
    # function.
    # Otherwise it hits a WARN_ON() and outputs
    # > tegra-capture-vi: failed to initialize VB2 queue
    VIDEOBUF2_DMA_CONTIG = yes;

  } // (import ../common-arch.nix { inherit lib; })
  // lib.optionalAttrs realtime {
    PREEMPT_VOLUNTARY = lib.mkForce no; # Disable the one set in common-config.nix
    # These are the options enabled/disabled by source/generic_rt_build.sh (this file comes after source/source_sync.sh)
    PREEMPT_RT = yes;
    DEBUG_PREEMPT = no;
    KVM = no;
    EMBEDDED = yes;
    NAMESPACES = yes;
    CPU_IDLE_TEGRA18X = no;
    CPU_FREQ_GOV_INTERACTIVE = no;
    CPU_FREQ_TIMES = no;
    FAIR_GROUP_SCHED = no;
  } // structuredExtraConfig;

} // argsOverride)
