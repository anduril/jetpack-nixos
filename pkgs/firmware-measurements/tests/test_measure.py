import hashlib
import json
import subprocess
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import measure

FIXTURES = Path(__file__).parent / "fixtures"
KEY_A = "3767-000-0003--1-0--"
KEY_B = "3767-000-0005--1-0--"


def image(magic, digest):
    if isinstance(digest, int):
        digest = bytes([digest]) * 64
    data = bytearray(measure.HEADER_SIZE + 8)
    data[measure.MAGIC] = magic
    data[measure.DIGEST] = digest
    return bytes(data)


def signed_firmware(root, variants):
    """variants: key -> [(partition, file name, contents or None)]."""
    for key, rows in variants.items():
        directory = root / key
        directory.mkdir(parents=True)
        idx = []
        for number, (partition, name, data) in enumerate(rows):
            if data is not None and not (directory / name).exists():
                (directory / name).write_bytes(data)
            idx.append(
                f"{number}, 3:0:{partition}, 0, 4096, {name}, "
                f"{len(data or b'')}, 8, "
            )
        (directory / "flash.idx").write_text("\n".join(idx) + "\n")
    return root


def rows(platform, start=1):
    return [
        (
            f"A_{magic.decode()}",
            f"{magic.decode().lower()}.bin",
            image(magic, start + i),
        )
        for i, magic in enumerate(measure.FIRMWARE_ORDER[platform])
    ]


class PcrTests(unittest.TestCase):
    def test_observed_jetpack_ftpm_pcr0(self):
        for device, platform in (
            ("orin-nano-fused-jp6-ftpm", "t234"),
            ("orin-nano-fused-jp7-ftpm", "t234"),
            ("thor-agx-devkit-jp7-ftpm", "t264"),
        ):
            for boot in ("initial", "post-capsule"):
                with self.subTest(device=device, boot=boot):
                    observed = json.loads(
                        (FIXTURES / device / boot / "pcr0-observed.json").read_text()
                    )
                    with tempfile.TemporaryDirectory() as tmp:
                        root = signed_firmware(
                            Path(tmp),
                            {
                                KEY_B: [
                                    (
                                        f"A_{magic}",
                                        f"{magic}.bin",
                                        image(magic.encode(), bytes.fromhex(digest)),
                                    )
                                    for magic, digest in observed["bchDigests"].items()
                                ]
                            },
                        )
                        result = measure.measurements(platform, root, {KEY_B: {}})[
                            "variants"
                        ][KEY_B]["pcr0"]

                    events = observed["events"]
                    self.assertEqual(
                        [
                            (event["source"], event["eventType"], event.get("image"))
                            for event in events
                        ],
                        [
                            ("optee", "EV_POST_CODE", magic.decode())
                            for magic in measure.FIRMWARE_ORDER[platform]
                        ]
                        + [("efi", "EV_SEPARATOR", None)],
                    )
                    self.assertEqual(
                        [(e["eventType"], e["digests"]) for e in result["events"]],
                        [(e["eventType"], e["digests"]) for e in events],
                    )
                    for algorithm in measure.ALGORITHMS:
                        # Replay the observed log, extending only the banks each event has.
                        value = bytes(hashlib.new(algorithm).digest_size)
                        for event in events:
                            if algorithm in event["digests"]:
                                value = hashlib.new(
                                    algorithm,
                                    value + bytes.fromhex(event["digests"][algorithm]),
                                ).digest()
                        self.assertEqual(value.hex(), observed["pcr0"][algorithm])
                        self.assertEqual(result[algorithm], observed["pcr0"][algorithm])

    def test_order_banks_and_separator(self):
        for platform, order in measure.FIRMWARE_ORDER.items():
            with self.subTest(platform=platform):
                images = {magic: bytes([i + 1]) * 64 for i, magic in enumerate(order)}
                result = measure.pcr0(platform, images)
                self.assertEqual(
                    [e["name"] for e in result["events"]],
                    [*(magic.decode() for magic in order), "separator"],
                )
                for algorithm in measure.ALGORITHMS:
                    expected = bytes(hashlib.new(algorithm).digest_size)
                    for magic in order:
                        digest = images[magic]
                        if algorithm != "sha512":
                            digest = hashlib.new(algorithm, digest).digest()
                        expected = hashlib.new(algorithm, expected + digest).digest()
                    if algorithm != "sha512":
                        separator = hashlib.new(algorithm, bytes(4)).digest()
                        expected = hashlib.new(algorithm, expected + separator).digest()
                    self.assertEqual(result[algorithm], expected.hex())
                self.assertNotIn("sha512", result["events"][-1]["digests"])

    def test_missing_images(self):
        for platform, order in measure.FIRMWARE_ORDER.items():
            for missing in order:
                with self.subTest(platform=platform, missing=missing):
                    images = {magic: bytes(64) for magic in order if magic != missing}
                    with self.assertRaisesRegex(
                        ValueError, f"Missing {missing.decode()} firmware image$"
                    ):
                        measure.pcr0(platform, images)

    def test_truncated_signed_header(self):
        with self.assertRaisesRegex(ValueError, "Truncated MB2B"):
            measure.signed_digest(image(b"MB2B", 1)[:0x1404], "t234")


class SignedFirmwareTests(unittest.TestCase):
    def measure(self, platform, variants, metadata=None, enforce=True):
        with tempfile.TemporaryDirectory() as tmp:
            root = signed_firmware(Path(tmp), variants)
            return measure.measurements(
                platform, root, metadata or {key: {} for key in variants}, enforce
            )

    def test_unenforced_failure_reports_reason(self):
        result = self.measure(
            "t234",
            {KEY_A: rows("t234")[:2], KEY_B: rows("t234")},
            {KEY_A: {"fuseMode": 1}, KEY_B: {}},
            enforce=False,
        )["variants"]
        self.assertEqual(
            result[KEY_A],
            {
                "fuseMode": 1,
                "images": None,
                "pcr0": None,
                "reason": f"Missing CPBL firmware image in variant {KEY_A}",
            },
        )
        self.assertIsNotNone(result[KEY_B]["pcr0"])

    def test_unenforced_unsupported_soc_and_missing_directory(self):
        unsupported = self.measure("t194", {KEY_A: rows("t234")}, enforce=False)
        self.assertIn("unsupported for t194", unsupported["variants"][KEY_A]["reason"])
        missing = self.measure(
            "t234", {KEY_A: rows("t234")}, {KEY_B: {}}, enforce=False
        )
        self.assertIsNone(missing["variants"][KEY_B]["pcr0"])
        self.assertIn("flash.idx", missing["variants"][KEY_B]["reason"])

    def test_variants_and_metadata(self):
        result = self.measure(
            "t234",
            {KEY_A: rows("t234", 1), KEY_B: rows("t234", 9)},
            {
                KEY_A: {"boardSpec": "a-spec", "fuseMode": 2},
                KEY_B: {"boardSpec": "b-spec", "fuseMode": 1},
            },
        )
        self.assertEqual(result["version"], 2)
        self.assertEqual(result["platform"], "t234")
        a, b = result["variants"][KEY_A], result["variants"][KEY_B]
        self.assertEqual((a["boardSpec"], a["fuseMode"]), ("a-spec", 2))
        self.assertEqual((b["boardSpec"], b["fuseMode"]), ("b-spec", 1))
        self.assertNotEqual(a["pcr0"]["sha256"], b["pcr0"]["sha256"])
        self.assertEqual(
            a["images"]["MB2B"],
            {
                "file": "mb2b.bin",
                "sha256": hashlib.sha256(image(b"MB2B", 1)).hexdigest(),
            },
        )
        self.assertEqual(
            a["pcr0"],
            measure.pcr0(
                "t234",
                {
                    m: bytes([i + 1]) * 64
                    for i, m in enumerate(measure.FIRMWARE_ORDER["t234"])
                },
            ),
        )

    def test_only_reported_variants(self):
        result = self.measure(
            "t234", {KEY_A: rows("t234"), KEY_B: rows("t234")}, {KEY_A: {}}
        )
        self.assertEqual(list(result["variants"]), [KEY_A])

    def test_ignores_unmeasured_and_empty_rows(self):
        result = self.measure(
            "t264",
            {
                KEY_A: [
                    ("A_VER", "ver.txt", b"NV4\n"),
                    ("A_secondary_gpt", "", None),
                    ("A_dce-fw", "dce.bin", image(b"DCEF", 7)),
                ]
                + rows("t264")
            },
        )
        self.assertEqual(
            set(result["variants"][KEY_A]["images"]),
            {m.decode() for m in measure.FIRMWARE_ORDER["t264"]},
        )

    def test_ab_slots_and_symlinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            leaf = root / "leaf" / "cpubl.bin"
            leaf.parent.mkdir()
            leaf.write_bytes(image(b"CPBL", 3))
            signed_firmware(
                root,
                {KEY_A: rows("t234")[:2] + [("A_cpu-bootloader", "cpubl.bin", None)]},
            )
            (root / KEY_A / "cpubl.bin").symlink_to(leaf)
            idx = root / KEY_A / "flash.idx"
            idx.write_text(
                idx.read_text()
                + "9, 3:0:B_cpu-bootloader, 0, 4096, cpubl.bin, 0, 8, \n"
            )
            result = measure.measurements("t234", root, {KEY_A: {}})
        self.assertEqual(
            result["variants"][KEY_A]["images"]["CPBL"]["file"], "cpubl.bin"
        )

    def test_conflicting_images(self):
        with self.assertRaisesRegex(
            ValueError, f"Conflicting TOSB images in {KEY_A}: tosb.bin and other.bin"
        ):
            self.measure(
                "t234",
                {
                    KEY_A: rows("t234")
                    + [("B_secure-os", "other.bin", image(b"TOSB", 99))]
                },
            )

    def test_missing_image_names_variant(self):
        with self.assertRaisesRegex(
            ValueError, f"Missing CPBL firmware image in variant {KEY_A}$"
        ):
            self.measure("t234", {KEY_A: rows("t234")[:2]})

    def test_missing_variant_directory(self):
        with self.assertRaises(FileNotFoundError):
            self.measure("t234", {KEY_A: rows("t234")}, {KEY_B: {}})

    def test_invalid_flash_idx(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / KEY_A).mkdir()
            (Path(tmp) / KEY_A / "flash.idx").write_text("0, 3:0:A_mb2\n")
            with self.assertRaisesRegex(ValueError, "Invalid flash.idx row"):
                measure.measurements("t234", Path(tmp), {KEY_A: {}}, enforce=True)

    def test_unsupported_soc(self):
        with self.assertRaisesRegex(ValueError, "unsupported for t194"):
            self.measure("t194", {KEY_A: rows("t234")})


class CliTests(unittest.TestCase):
    def test_cli(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            root = signed_firmware(tmp / "signed", {KEY_A: rows("t234")})
            (tmp / "variants.json").write_text(json.dumps({KEY_A: {"fuseMode": 1}}))
            run = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(Path(measure.__file__)),
                    "t234",
                    str(root),
                    str(tmp / "variants.json"),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(
                json.loads(run.stdout),
                measure.measurements("t234", root, {KEY_A: {"fuseMode": 1}}),
            )


if __name__ == "__main__":
    unittest.main()
