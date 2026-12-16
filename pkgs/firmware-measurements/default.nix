{ lib, stdenvNoCC, python3 }:
assert lib.assertMsg (lib.versionAtLeast python3.version "3.11")
  "jetson-firmware-measurements requires Python 3.11 or later";
stdenvNoCC.mkDerivation {
  pname = "jetson-firmware-measurements";
  version = "2";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./measure.py ./tests ];
  };
  nativeBuildInputs = [ python3 ];
  buildInputs = [ python3 ];
  dontConfigure = true;
  dontBuild = true;
  doCheck = true;
  checkPhase = ''
    runHook preCheck
    python3 -B -m unittest discover -s tests -v
    runHook postCheck
  '';
  installPhase = ''
    runHook preInstall
    install -Dm755 measure.py "$out/bin/jetson-firmware-measurements"
    patchShebangs --host "$out/bin/jetson-firmware-measurements"
    runHook postInstall
  '';
  meta = {
    description = "Predict Jetson firmware PCR 0 from a decomposed signedFirmware";
    mainProgram = "jetson-firmware-measurements";
    platforms = lib.platforms.linux;
  };
}
