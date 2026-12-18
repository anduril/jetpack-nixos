# baseRcm@variant: a stock `flash.sh --no-flash --rcm-boot` run with a dummy
# kernel and initrd. rcmBundle is built from its rcmbootcmd.txt, blob.xml and
# boot.img parameters.
{ lib, cfg, callPackage, additionalDtbOverlays ? [ ] }:
callPackage ./base-flash.nix {
  mode = "rcm";
  setup = ''
    # Only boot.img takes them; bootImg builds the real one.
    echo nv-rcm-dummy-kernel > kernel/Image
    echo nv-rcm-dummy-initrd > bootloader/l4t_initrd.img
    export INITRD_IN_BOOTIMG=yes
  '';
  # -r as mkRcmBootScript: JetPack 7 would rebuild system.img otherwise.
  flashMode = "--rcm-boot" + lib.optionalString (lib.versionAtLeast cfg.majorVersion "7") " -r";
  collect = ''
    # $work holds the resolved layout; $rcm (rcmboot's) holds blob.xml.
    rcm=$(sed -n 2p $TMPDIR/workdirs)
    cp -L $work/flash.xml.tmp $work/ratchet_blob.bin $out/

    # Host-side RCM needs only rcmbootcmd.txt's referenced files; blob.bin is
    # rebuilt from blob.xml's inputs (blob/) so the real kernel can go in.
    mkdir $out/rcm $out/blob $out/bootimg
    cp bootloader/rcmboot_blob/rcmbootcmd.txt $out/rcm/
    for f in $(grep -oE -- '--download [^ ]+ [^ ]+' bootloader/rcmboot_blob/rcmbootcmd.txt | cut -d' ' -f3); do
      [[ $f = blob.bin ]] || cp bootloader/rcmboot_blob/$f $out/rcm/
    done
    cp $rcm/blob.xml $out/blob/
    for f in $(xmlstarlet sel -t -m //file -v @name -n $rcm/blob.xml); do cp -L "$rcm/$f" $out/blob/; done
    # boot.img v0 header: board name at 48, cmdline at 64 and 608.
    # https://source.android.com/docs/core/architecture/bootloader/boot-image-header#header-v0
    dd if=bootloader/boot.img bs=1 skip=48 count=16 status=none | tr -d '\0' > $out/bootimg/board
    { dd if=bootloader/boot.img bs=1 skip=64 count=512 status=none
      dd if=bootloader/boot.img bs=1 skip=608 count=1024 status=none; } | tr -d '\0' > $out/bootimg/cmdline
  '';
  extraArgs = { inherit additionalDtbOverlays; };
}
