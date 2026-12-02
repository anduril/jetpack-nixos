#!/usr/bin/env python3
"""Predict Jetson firmware PCR 0 from a decomposed signedFirmware."""

import argparse
import hashlib
import json
from pathlib import Path

# The images OP-TEE's fTPM measures into PCR 0, in event order. Sources are
# listed in README.md.
FIRMWARE_ORDER = {
    "t234": (b"MB2B", b"TOSB", b"CPBL"),
    "t264": (b"MB2B", b"BL31", b"BL32", b"SECP", b"CPBL"),
}
ALGORITHMS = ("sha256", "sha384", "sha512")
MAGIC = slice(0x1400, 0x1404)
DIGEST = slice(0x1460, 0x14A0)
HEADER_SIZE = DIGEST.stop


def signed_digest(header, platform):
    """The (magic, 64-byte BCH digest) of a measured image, else None."""
    magic = header[MAGIC]
    if magic not in FIRMWARE_ORDER[platform]:
        return None
    if len(header) < HEADER_SIZE:
        raise ValueError(f"Truncated {magic.decode()} signed header")
    return magic, header[DIGEST]


def validate_images(platform, images, context=""):
    for magic in FIRMWARE_ORDER[platform]:
        if magic not in images:
            raise ValueError(f"Missing {magic.decode()} firmware image{context}")


def pcr0(platform, images):
    """PCR 0 per bank, and its events, from each image's BCH digest."""
    validate_images(platform, images)
    values = {name: bytes(hashlib.new(name).digest_size) for name in ALGORITHMS}
    events = []
    for magic in FIRMWARE_ORDER[platform]:
        measured = images[magic]
        digests = {
            name: measured if name == "sha512" else hashlib.new(name, measured).digest()
            for name in ALGORITHMS
        }
        events.append(
            {
                "name": magic.decode(),
                "pcr": 0,
                "eventType": "EV_POST_CODE",
                "digests": {name: digest.hex() for name, digest in digests.items()},
            }
        )
        for name, digest in digests.items():
            values[name] = hashlib.new(name, values[name] + digest).digest()

    # NVIDIA UEFI hash masks include only SHA-256 and SHA-384:
    # r36.5.1: https://github.com/NVIDIA/edk2-nvidia/blob/r36.5.1/Platform/NVIDIA/NVIDIA.common.dsc.inc#L1110-L1111
    # r39.2.1: https://github.com/NVIDIA/edk2-nvidia/blob/r39.2.1/Platform/NVIDIA/NVIDIA.common.dsc.inc#L1158-L1159
    separator = {name: hashlib.new(name, bytes(4)).digest() for name in ALGORITHMS[:2]}
    events.append(
        {
            "name": "separator",
            "pcr": 0,
            "eventType": "EV_SEPARATOR",
            "data": "00000000",
            "digests": {name: digest.hex() for name, digest in separator.items()},
        }
    )
    for name, digest in separator.items():
        values[name] = hashlib.new(name, values[name] + digest).digest()
    return {name: value.hex() for name, value in values.items()} | {"events": events}


def variant_images(directory, platform):
    """The measured images among the files a variant's flash.idx flashes."""
    images = {}
    files = {}
    seen = set()
    for line in (directory / "flash.idx").read_text().splitlines():
        fields = line.split(", ")
        if len(fields) < 5:
            raise ValueError(f"Invalid flash.idx row in {directory.name}: {line!r}")
        name = fields[4]
        # A/B slots usually flash the same file.
        if not name or name in seen:
            continue
        seen.add(name)
        path = directory / name
        with path.open("rb") as stream:
            measured = signed_digest(stream.read(HEADER_SIZE), platform)
        if measured is None:
            continue
        magic, digest = measured
        if magic in images and images[magic] != digest:
            raise ValueError(
                f"Conflicting {magic.decode()} images in {directory.name}: "
                f"{files[magic]} and {name}"
            )
        images[magic] = digest
        files[magic] = name
    validate_images(platform, images, f" in variant {directory.name}")
    return images, files


def file_sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def variant_measurement(platform, directory):
    if platform not in FIRMWARE_ORDER:
        raise ValueError(f"Firmware PCR 0 layout is unsupported for {platform}")
    images, files = variant_images(directory, platform)
    return {
        "images": {
            magic.decode(): {
                "file": files[magic],
                "sha256": file_sha256(directory / files[magic]),
            }
            for magic in FIRMWARE_ORDER[platform]
        },
        "pcr0": pcr0(platform, images),
    }


def measurements(platform, signed_firmware, variants, enforce=False):
    """Without enforce, a variant that can't be measured gets null images
    and pcr0 and a reason, so the firmware build itself still succeeds."""
    result = {}
    for key, metadata in sorted(variants.items()):
        try:
            measured = variant_measurement(platform, signed_firmware / key)
        except (ValueError, OSError) as error:
            if enforce:
                raise
            measured = {"images": None, "pcr0": None, "reason": str(error)}
        result[key] = metadata | measured
    return {"version": 2, "platform": platform, "variants": result}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", help="SoC type, t234 or t264")
    parser.add_argument(
        "signed_firmware", type=Path, help="signedFirmware: <variant>/flash.idx"
    )
    parser.add_argument(
        "variants",
        type=Path,
        help="JSON object: variant directory name -> metadata to report",
    )
    parser.add_argument(
        "--enforce",
        action="store_true",
        help="fail instead of reporting pcr0: null and a reason",
    )
    args = parser.parse_args()
    variants = json.loads(args.variants.read_text())
    print(
        json.dumps(
            measurements(args.platform, args.signed_firmware, variants, args.enforce),
            indent=2,
            sort_keys=True,
        )
    )


if __name__ == "__main__":
    main()
