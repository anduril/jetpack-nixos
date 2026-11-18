# baseColdboot@variant: a stock `flash.sh --no-flash --sign` run on stub images.
# Its flash.idx, images, layout, ratchet blob and overlay set are what the leaves
# are signed against and signedFirmware is assembled from.
{ lib, cfg, jetpack, callPackage, inputs ? [ ] }:
let
  signedDir = if cfg.firmware.secureBoot.sbkFile != null then "enc_signed" else "signed";
in
callPackage ./base-flash.nix {
  mode = "coldboot";
  flashMode = "--sign";
  collect = ''
    signed=bootloader/${signedDir}
    cp $signed/flash.idx $out/images/
    # Column 5 of flash.idx is the image file. Signed ones live in $signed;
    # the rest come straight from bootloader/.
    while IFS=", " read -r _ _ _ _ partfile _; do
      if [[ -n "$partfile" && ! -e "$out/images/$partfile" ]]; then
        if [[ -f "$signed/$partfile" ]]; then cp "$signed/$partfile" $out/images/; else cp "bootloader/$partfile" $out/images/; fi
      fi
    done < $signed/flash.idx
    cp -L $work/flash.xml.tmp $work/ratchet_blob.bin $out/
    ${lib.optionalString (jetpack.socType == "t234") "cp $signed/br_bct_b_BR.bct $out/"}
  '' +
  lib.concatMapStringsSep "\n" (f: "cp -L $work/${f} $out/inputs/\n") inputs;
}
