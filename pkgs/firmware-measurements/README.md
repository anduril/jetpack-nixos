# Firmware Measurements

With `hardware.nvidia-jetpack.firmware.decomposedFirmware.enable`, every
artifact that installs firmware includes `firmware-measurements.json`: the
predicted PCR 0 for each `firmware.variants` entry. Without decomposed
firmware, these files do not exist.

| Derivation | Location | Source |
| --- | --- | --- |
| `signedFirmware` | `out/.firmware-measurements.json` | Measured from the images this build signed |
| `bup` | `out/firmware-measurements.json` | Copied from `signedFirmware` |
| `uefiCapsuleUpdate` | `firmwareMeasurements` output | Copied from `bup` |
| `flashInitrd` | `out/firmware-measurements.json` | Copied from `signedFirmware` |
| `initrdFlashScript` | `out/firmware-measurements.json` | Copied from `flashInitrd` |

All copies have identical contents. `signedFirmware` uses a dotfile so that
the variant glob in `flash-from-device` skips it. The capsule needs a
separate output because its `out` is the capsule file itself.
`system.build.firmwareMeasurements` (also
`hardware.nvidia-jetpack.firmwarePkgs.firmwareMeasurements`) is a standalone
copy of the `signedFirmware` file.

Signing is nondeterministic, so each rebuild of `signedFirmware` produces
different images and PCRs. The measurement therefore runs in the signing
build, and the JSON is stored in the same store path as the images. Each
consumer copies the file into its own output and does not link to it. A link
would resolve to the measurements of whichever `signedFirmware` build the
local store holds. A copy is fetched with its artifact.

Take the measurements from the artifact you deploy. For example, use
`uefiCapsuleUpdate.firmwareMeasurements` for a capsule. The standalone
`system.build.firmwareMeasurements` matches an artifact only if both come
from the same `signedFirmware` build. To confirm that a device runs the
measured images, compare each `images.<magic>.sha256` value with the
corresponding image in the artifact.

PCR 0 measures the firmware the device boots from its boot media. The
temporary RCM firmware that the initrd flasher runs does not affect it.

## Output

```json
{
  "version": 2,
  "platform": "t234",
  "variants": {
    "<signedFirmware directory>": {
      "boardSpec": "<BUP board spec the capsule selects these images by>",
      "fuseMode": 1,
      "images": { "MB2B": { "file": "...", "sha256": "..." } },
      "pcr0": {
        "sha256": "...", "sha384": "...", "sha512": "...",
        "events": [ { "name": "MB2B", "pcr": 0, "eventType": "EV_POST_CODE", "digests": { } } ]
      }
    }
  }
}
```

- `fuseMode`: the BUP update mode, `1` for non-production fuses and `2` for
  production fuses.
- `images`: the measured image for each event, with its file name in
  `signedFirmware/<variant>/` and the SHA-256 of that file.
- `pcr0.events`: the ordered firmware and separator events, with the
  digest for each bank.

Only Orin (`t234`) and Thor (`t264`) are supported. Decomposed firmware
requires L4T r36 or newer, which covers only these SoCs.

By default, a measurement failure fails the `signedFirmware` build, and with
it the capsule and flasher builds. A variant can fail if its images cannot be
found or if its headers do not match the model. Set
`hardware.nvidia-jetpack.firmware.measurements.enforce = false` to build the
firmware anyway. Such a variant then has `images: null`, `pcr0: null` and a
`reason` string.

## Measurement Model

The header offsets, event order and bank-specific digest handling come from
NVIDIA's `optee/samples/ftpm-helper/host/tool/ftpm_gen_measurement_list.py`:

- [L4T 36.5.2, revision c042ac75](https://gitlab.com/nvidia/nv-tegra/tegra/optee-src/nv-optee/-/blob/c042ac75cbf86b7b953757f6e9ff57ccbd49c820/optee/samples/ftpm-helper/host/tool/ftpm_gen_measurement_list.py)
  covers Orin.
- [L4T 39.2.1, revision 56d6543d](https://gitlab.com/nvidia/nv-tegra/tegra/optee-src/nv-optee/-/blob/56d6543d646fa22c6524f032bbd66c7f4c74ac05/optee/samples/ftpm-helper/host/tool/ftpm_gen_measurement_list.py)
  covers Orin and Thor.

The fTPM measures `MB2B`, `TOSB` and `CPBL` on Orin. On Thor it measures
`MB2B`, `BL31`, `BL32`, `SECP` and `CPBL`. Both helpers find each image by
the magic at offset `0x1400` and read the 64-byte BCH digest at offset
`0x1460`. For each firmware event, SHA-512 uses that digest directly, while
SHA-256 and SHA-384 hash those 64 bytes first. Both helpers append the
zero-valued separator only for SHA-256 and SHA-384.

The pinned UEFI sources use `PcdTpm2HashMask = 0x00000006` and
`PcdTcg2HashAlgorithmBitmap = 0x00000006`. They link only the SHA-256 and
SHA-384 hash instances into `Tcg2Dxe`:

- [EDK2 NVIDIA r36.5.1](https://github.com/NVIDIA/edk2-nvidia/blob/r36.5.1/Platform/NVIDIA/NVIDIA.common.dsc.inc#L1110)
  is the UEFI source used with L4T 36.5.2.
- [EDK2 NVIDIA r39.2.1](https://github.com/NVIDIA/edk2-nvidia/blob/r39.2.1/Platform/NVIDIA/NVIDIA.common.dsc.inc#L1158)
  is the UEFI source used with L4T 39.2.1.

Omitting the SHA-512 separator is specific to this NVIDIA UEFI
configuration. It is not a general EDK2 rule. Custom UEFI patches that change
hash masks, hash instances or PCR 0 events need a matching prediction model.
Agreement with the sources does not replace validation against the flashed
headers, complete event logs and live PCR values. `tests/fixtures` records
such observations from Orin and Thor devices.

## PCRs Not Included

This tool does not predict PCRs 1, 2 or 3 or publish their event lists.
UEFI can still extend these PCRs during boot. NVIDIA's
`ftpm_gen_measurement_list.py` generates PCR 0 only. It excludes UEFI
measurements for PCRs 1 through 8 and PCR 12.

- PCR 1 contains platform configuration. EDK2 measures `BootOrder` and the
  referenced `Boot####` variables into this PCR. These measurements can
  detect changes to boot entries and their order. Entries can contain
  device-specific data, such as MAC addresses and storage device paths.
  The signed firmware images do not determine these variables. A common
  expected PCR value requires control of the boot variables on each device.
- PCR 2 contains external firmware code, such as EFI drivers and option
  ROMs. EDK2 measures loaded EFI boot-service and runtime drivers into this
  PCR. These measurements can identify external code when it is loaded.
  The saved Orin EFI event log contains only a separator event for PCR 2.
  The signed firmware does not determine which external drivers or option
  ROMs a device loads.
- PCR 3 contains external firmware configuration, such as data for
  pluggable hardware. The saved Orin EFI event log contains only a
  separator event for PCR 3. It contains no external configuration
  measurement to predict from the signed firmware.

A separator event alone identifies no firmware image or configuration.
The Orin observations do not establish event sequences for PCRs 1 through
3 on all devices. Thor PCR 0 has been validated, but event sequences for
PCRs 1 through 3 have not been checked on Thor. Before you use these PCRs
in a policy, check the complete EFI event log and verify that its replay
matches the live PCR values.
