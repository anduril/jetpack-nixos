{ buildFromDebs
, egl-gbm
, l4t-3d-core
, l4t-core
, mesa
,
}:
buildFromDebs {
  pname = "nvidia-l4t-gbm";
  buildInputs = [ l4t-core l4t-3d-core mesa ];
  postPatch = ''
    # Replace prebuilt libnvidia-egl-gbm.so (upstream NVIDIA/egl-gbm, no Tegra-specific
    # patches) with nixpkgs' source-built egl-gbm, keeping closed-source libnvidia-allocator.so
    # from the deb.
    rm -f lib/libnvidia-egl-gbm.so* share/egl/egl_external_platform.d/nvidia_gbm.json
    ln -s ${egl-gbm}/lib/libnvidia-egl-gbm.so* lib/
    ln -s ${egl-gbm}/share/egl/egl_external_platform.d/15_nvidia_gbm.json share/egl/egl_external_platform.d/15_nvidia_gbm.json

    # Replace incorrect symlinks
    ln -sf ../libnvidia-allocator.so lib/gbm/nvidia-drm_gbm.so
    ln -sf ../libnvidia-allocator.so lib/gbm/tegra_gbm.so
    ln -sf ../libnvidia-allocator.so lib/gbm/tegra-udrm_gbm.so
  '';
}
