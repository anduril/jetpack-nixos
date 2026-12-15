{ buildFromDebs
, dlopenOverride
, gtk3
, l4tAtLeast
, l4t-core
, l4t-multimedia
, l4t-openwfd ? null
, lib
, stdenv
, v4l2PluginSupport ? true
,
}:
buildFromDebs {
  pname = "nvidia-l4t-camera";
  buildInputs = [ stdenv.cc.cc.lib l4t-core l4t-multimedia ]
    ++ lib.optionals v4l2PluginSupport [ gtk3 ]
    ++ lib.optionals (l4tAtLeast "39") [ l4t-openwfd ];

  # The V4L2 Argus plugin (libv4l2_nvargus.so) is the only file that links GTK 3.
  postPatch =
    if v4l2PluginSupport then ''
      ln -srfv lib/libv4l2_nvargus.so lib/libv4l/plugins/nv/libv4l2_nvargus.so
    '' else ''
      rm lib/libv4l2_nvargus.so lib/libv4l/plugins/nv/libv4l2_nvargus.so
    '';

  # Unfortunately we have to do this dlopenOverride in postFixupHooks because autoPathElf and addDriverRunpaths override
  # the needed and rpath sections of the binary leading to our changes getting removed.
  preFixup = ''
    postFixupHooks+=('
      ${ dlopenOverride { "/usr/lib/aarch64-linux-gnu/tegra-egl/libEGL_nvidia.so.0" = "/run/opengl-driver/lib/libEGL_nvidia.so.0"; } "$out/lib/libnvscf.so" }
      ${ dlopenOverride { "/usr/lib/aarch64-linux-gnu/tegra-egl/libEGL_nvidia.so.0" = "/run/opengl-driver/lib/libEGL_nvidia.so.0"; } "$out/lib/libnvargus_socketclient.so" }
      ${ dlopenOverride { "/usr/lib/aarch64-linux-gnu/tegra-egl/libEGL_nvidia.so.0" = "/run/opengl-driver/lib/libEGL_nvidia.so.0"; } "$out/lib/libnvargus.so" }
      ${ dlopenOverride { "/usr/lib/aarch64-linux-gnu/tegra-egl/libEGL_nvidia.so.0" = "/run/opengl-driver/lib/libEGL_nvidia.so.0"; } "$out/lib/libnvargus_socketserver.so" }
    ')
  '';
}
