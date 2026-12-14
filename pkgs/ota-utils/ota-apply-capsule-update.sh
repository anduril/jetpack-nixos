#!/usr/bin/env bash
set -euo pipefail

source "@ota_helpers@"

capsuleFile=$1

boardspec=$(tegra-boardspec)
detect_can_write_runtime_uefi_vars "$boardspec"

# Check for the EFI Variable BootChainFwStatus. It must be cleared before a
# a capsule update can be applied.
fwstat=/sys/firmware/efi/efivars/BootChainFwStatus-781e084c-a330-417c-b678-38e696380cb9
if [ -f $fwstat ]; then
  echo "Detected previous capsule update failure. Please run ota-check-firmware" >&2
  # Without runtime variable writes the clear only lands on the next reboot, so
  # this is expected right after ota-setup-efivars. Anywhere else it means the
  # capsule was not staged, which callers need to see.
  if [[ -n "$noRuntimeUefiWrites" ]]; then
    exit 0
  fi
  exit 1
fi

# Check for @efiSysMountPoint@ (defaults to /boot) being an ESP. On Xavier AGX,
# even though the efi vars need to be written to an ESP on the emmc, capsule
# updates can still be written to an ESP partition at @efiSysMountPoint@ on
# other devices (e.g. nvme)
if ! mountpoint -q @efiSysMountPoint@; then
  echo "@efiSysMountPoint@ is not mounted"
  exit 1
fi

install -Dm0644 "$capsuleFile" @efiSysMountPoint@/EFI/UpdateCapsule/TEGRA_BL.Cap
sync @efiSysMountPoint@/EFI/UpdateCapsule/TEGRA_BL.Cap

set_efi_var OsIndications-8be4df61-93ca-11d2-aa0d-00e098032b8c "\x07\x00\x00\x00\x04\x00\x00\x00\x00\x00\x00\x00"

echo "An update for Jetson firmware will be applied during the next reboot."
echo "The next reboot may take an extra 5 minutes or so."
echo "Do not disconnect power during the reboot, or the firmware upgrade will not be applied"
