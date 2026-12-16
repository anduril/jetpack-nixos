{ buildFromDebs
, dlopenOverride
, gitRepos
, l4tAtLeast
, l4t-core
, l4t-multimedia
, l4t-openwfd ? null
, lib
, libglvnd
, libv4l
, libx11
, stdenv
,
}:
buildFromDebs {
  pname = "nvidia-l4t-camera";
  buildInputs = [ stdenv.cc.cc.lib l4t-core l4t-multimedia libglvnd libx11 ] ++ lib.optionals (l4tAtLeast "39") [ l4t-openwfd ];

  # Rebuild libv4l2_nvargus.so from source without GTK 3.
  # NVIDIA's prebuilt libv4l2_nvargus.so compiles all of argus/samples/utils/gtk/*.cpp and links
  # gtk3/cairo/glib/libX11 solely because EGLGlobal.cpp references Window::getInstance() inside
  # `if (!m_disableWindow)`, even though libv4l2_nvargus instantiates EGLDisplayHolder(true).
  postPatch = ''
    nvargusBuildDir=$(mktemp -d)
    cp ${l4t-multimedia}/argus/samples/utils/EGLGlobal.cpp "$nvargusBuildDir/EGLGlobal.cpp"
    substituteInPlace "$nvargusBuildDir/EGLGlobal.cpp" \
      --replace-fail '#include "Window.h"' "" \
      --replace-fail 'Window::getInstance().onDisplayTermination(m_display);' ""

    $CXX \
      -O2 -fPIC -shared -pthread -fno-rtti -std=gnu++14 -Wall \
      -DHAVE_VISIBILITY=1 -fvisibility=hidden \
      -I"${gitRepos."tegra/v4l2-src/libv4l2_nvargus"}/libv4l2_nvargus/inc" \
      -I"${l4t-multimedia}/argus/include" \
      -I"${l4t-multimedia}/argus/samples/utils" \
      -I"${l4t-multimedia}/include" \
      -I"${lib.getDev libv4l}/include" \
      -I"${lib.getDev libglvnd}/include" \
      ${gitRepos."tegra/v4l2-src/libv4l2_nvargus"}/libv4l2_nvargus/*.cpp \
      "$nvargusBuildDir/EGLGlobal.cpp" \
      -L./lib -L"${l4t-multimedia}/lib" -L"${lib.getLib libglvnd}/lib" \
      -Wl,-soname,libv4l2_nvargus.so \
      -Wl,-Bsymbolic \
      -Wl,--no-undefined \
      -Wl,--unresolved-symbols=ignore-in-shared-libs \
      -lnvv4l2 -lEGL -lnvbufsurface -lnvargus_socketclient -ldl -lm \
      -o lib/libv4l2_nvargus.so

    rm -rf "$nvargusBuildDir"

    ln -srfv lib/libv4l2_nvargus.so lib/libv4l/plugins/nv/libv4l2_nvargus.so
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
