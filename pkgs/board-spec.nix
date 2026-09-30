# Board spec file (equivalent to firmware variant contents) used by FSKP for example.
#
# Typical structure:
#   BOARDID=${boardid}
#   BOARDSKU=${boardsku}
#   CHIP_SKU=${chipsku}
#   FAB=${fab}
#   BOARDREV=${boardrev}
#   FUSELEVEL=${fuselevel}
#   CHIPREV=${chiprev}
#   RAMCODE_ID=${ramcode}
{ lib
, writeText
, name ? null
, firmwareVariant ? { }
,
}:
let
  defaults = {
    boardid = "";
    boardsku = "";
    chipsku = null;
    fab = "";
    boardrev = null; # FSKP example board specs omit this by default.
    fuselevel = "fuselevel_production";
    chiprev = null; # FSKP example board specs omit this by default.
    ramcode = null;
  };
  boardSpec = builtins.intersectAttrs
    defaults
    (lib.filterAttrs (_: v: v != null) (defaults // firmwareVariant));
  prefix = lib.optionalString (name != null) "${name}-";
in
writeText "${prefix}board-spec.env" (
  lib.concatMapAttrsStringSep
    "\n"
    (
      k: v:
      let
        key = (
          if k == "ramcode" then "RAMCODE_ID"
          else if k == "chipsku" then "CHIP_SKU"
          else lib.toUpper k
        );
      in
      "${key}=\"${v}\""
    )
    boardSpec
)
