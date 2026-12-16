{ alsa-lib
, buildFromDebs
, cudaPackages
, fetchurl
, gitRepos
, glib
, gst_all_1
, l4t-camera
, l4t-cuda
, l4t-multimedia
, l4tAtLeast
, lib
, libdrm
, libglvnd
, libv4l
, libx11
, libxext
, pkg-config
, wayland
, wayland-protocols
, wayland-scanner
,
}:
let
  iviApplicationXml = fetchurl {
    url = "https://gitlab.freedesktop.org/wayland/weston/-/raw/14.0.0/protocol/ivi-application.xml";
    sha256 = "1k650jc2i40lvyinhlp7411bczbqcmd4z8in1zymnigdvn010as5";
  };
in
buildFromDebs {
  pname = "nvidia-l4t-gstreamer";
  repo = if l4tAtLeast "36" then "common" else "t234";
  nativeBuildInputs = [ pkg-config wayland-scanner ];
  buildInputs = [
    alsa-lib
    (cudaPackages.cccl or cudaPackages.cuda_cccl)
    cudaPackages.cuda_cudart
    glib
    gst_all_1.gstreamer
    gst_all_1.gst-plugins-base
    l4t-camera
    l4t-cuda
    l4t-multimedia
    libdrm
    libglvnd
    libx11
    libxext
    wayland
  ] ++ [ (if l4tAtLeast "39" then cudaPackages.cuda_crt else cudaPackages.cuda_nvcc) ];

  # Rebuild open-source GStreamer plugins, helper libs, and sample apps from pinned
  # gitRepos against nixpkgs' GStreamer/GLib/Wayland/X11/ALSA ABI.
  postPatch = ''
    gstBuildDir=$(mktemp -d)
    commonLibDirs="-L./lib -L${l4t-multimedia}/lib -L${l4t-camera}/lib -L${l4t-cuda}/lib -L${lib.getLib libglvnd}/lib -L${lib.getLib libdrm}/lib"
    gstBasePkgs="gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0 gstreamer-allocators-1.0 glib-2.0"

    # buildGstShared <compiler> <output> <pkg-config-pkgs> <extra-cflags> <src-dir-or-files> <extra-libs>
    buildGstShared() {
      local cc="$1" out="$2" pkgs="$3" cflags="$4" srcs="$5" libs="$6"
      # shellcheck disable=SC2086
      $cc -O2 -fPIC -shared -Wl,--as-needed -Wl,--no-undefined -Wl,--unresolved-symbols=ignore-in-shared-libs \
        -I"${l4t-multimedia}/include" \
        $(pkg-config --cflags $pkgs) $cflags $srcs \
        $commonLibDirs $libs $(pkg-config --libs $pkgs) \
        -o "$out"
    }

    # Helper libraries
    buildGstShared "$CC" lib/libgstnvcustomhelper.so.1.0.0 \
      "gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0" \
      "-Wl,-soname,libgstnvcustomhelper.so" \
      "$(find "${gitRepos."tegra/gst-src/libgstnvcustomhelper"}/gst-nvcustomhelper" -name '*.c')" \
      "-ldl"
    ln -sf libgstnvcustomhelper.so.1.0.0 lib/libgstnvcustomhelper.so

    ${lib.optionalString (l4tAtLeast "39") ''
      buildGstShared "$CXX" lib/libgstnvdsseimeta.so.1.0.0 \
        "gstreamer-1.0" \
        "-I${gitRepos."tegra/gst-src/libgstnvdsseimeta-public"}/gst-nvdsseimeta -Wl,-soname,libgstnvdsseimeta.so.1.0.0" \
        "$(find "${gitRepos."tegra/gst-src/libgstnvdsseimeta-public"}/gst-nvdsseimeta" -name '*.cpp')" \
        "-lcudart"
      ln -sf libgstnvdsseimeta.so.1.0.0 lib/libgstnvdsseimeta.so
    ''}

    # Core plugins
    buildGstShared "$CXX" lib/gstreamer-1.0/libgstnvtee.so \
      "$gstBasePkgs" \
      "-I${gitRepos."tegra/gst-src/gst-nvtee"}/gst-nvtee" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvtee"}/gst-nvtee" -name '*.cpp')" \
      ""

    buildGstShared "$CXX" lib/gstreamer-1.0/libgstnvarguscamerasrc.so \
      "$gstBasePkgs" \
      "-pthread -I${gitRepos."tegra/gst-src/gst-nvarguscamera"}/gst-nvarguscamera -I${l4t-multimedia}/argus/include -I${l4t-multimedia}/argus/samples/utils" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvarguscamera"}/gst-nvarguscamera" -name '*.cpp')" \
      "-lnvbufsurface -lnvbufsurftransform -lnvdsbufferpool -lnvargus_socketclient -lpthread"

    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvvidconv.so \
      "$gstBasePkgs" \
      "-I${gitRepos."tegra/gst-src/gst-nvvidconv"}/gst-nvvidconv" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvvidconv"}/gst-nvvidconv" -name '*.c')" \
      "-lnvbufsurface -lnvbufsurftransform -lnvdsbufferpool -lcudart -lEGL"

    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvcompositor.so \
      "$gstBasePkgs" \
      "-DGST_USE_UNSTABLE_API -I${gitRepos."tegra/gst-src/gst-nvcompositor"}/gst-nvcompositor" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvcompositor"}/gst-nvcompositor" -name '*.c')" \
      "-lnvbufsurface -lnvbufsurftransform -lnvdsbufferpool -lcudart"

    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvdrmvideosink.so \
      "glib-2.0 gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0 libdrm" \
      "-I${gitRepos."tegra/gst-src/libgstnvdrmvideosink"}/gst-nvdrmvideosink -I${gitRepos."tegra/gst-src/libgstnvdrmvideosink"}/gst-nvdrmvideosink/util" \
      "$(find "${gitRepos."tegra/gst-src/libgstnvdrmvideosink"}/gst-nvdrmvideosink" -name '*.c')" \
      "-lnvbufsurface -lnvbufsurftransform -lEGL -ldrm"

    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvvideo4linux2.so \
      "$gstBasePkgs" \
      "-DEXPLICITLY_ADDED=1 -DGETTEXT_PACKAGE=1 -DHAVE_LIBV4L2=1 -DUSE_V4L2_TARGET_NV=1 -I${gitRepos."tegra/gst-src/gst-nvvideo4linux2"} -I${gitRepos."tegra/gst-src/gst-nvvideo4linux2"}/gst-v4l2 -I${lib.getDev libv4l}/include" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvvideo4linux2"}/gst-v4l2" -name '*.c')" \
      "-lnvv4l2 -lnvbufsurface -lnvbufsurftransform -lgstnvdsseimeta -lgstnvcustomhelper"

    buildGstShared "$CXX" lib/gstreamer-1.0/libgstnvv4l2camerasrc.so \
      "$gstBasePkgs" \
      "-DEXPLICITLY_ADDED=1 -DGETTEXT_PACKAGE=1 -DHAVE_LIBV4L2=1 -DUSE_V4L2_TARGET_NV=1 -I${gitRepos."tegra/gst-src/gst-nvv4l2camera"}/gst-nvv4l2camera -I${gitRepos."tegra/gst-src/gst-nvv4l2camera"}/gst-nvv4l2camera/cuda -I${lib.getDev libv4l}/include" \
      "$(find "${gitRepos."tegra/gst-src/gst-nvv4l2camera"}/gst-nvv4l2camera" -name '*.cpp')" \
      "-lnvv4l2 -lnvbufsurface -lnvbufsurftransform -lcuda -lcudart"

    nvVideoSinksDir="${gitRepos."tegra/gst-src/libgstnvvideosinks"}/gst-plugins-nv-video-sinks"
    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvvideosinks.so \
      "glib-2.0 gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0" \
      "-DNV_VIDEO_SINKS_HAS_EGL -DNV_VIDEO_SINKS_HAS_GL -DNV_VIDEO_SINKS_HAS_NV3DSINK -DNV_VIDEO_SINKS_HAS_X11 -I${gitRepos."tegra/gst-src/libgstnvvideosinks"} -I$nvVideoSinksDir/common -I$nvVideoSinksDir/common/egl -I$nvVideoSinksDir/common/renderer -I$nvVideoSinksDir/common/x11" \
      "$(find "$nvVideoSinksDir" -name '*.c')" \
      "-lnvbufsurface -lGLESv2 -lEGL -lX11 -lm -lcuda -lcudart"

    ${lib.optionalString (l4tAtLeast "39") ''
      buildGstShared "$CC" lib/gstreamer-1.0/libgstnvunixfd.so \
        "$gstBasePkgs gio-2.0 gio-unix-2.0" \
        "-DEXPLICITLY_ADDED=1 -DGETTEXT_PACKAGE=1 -DHAVE_IPC_TARGET_NV=1 -I${gitRepos."tegra/gst-src/gst-nvunixfd"} -I${gitRepos."tegra/gst-src/gst-nvunixfd"}/gst-nvunixfd" \
        "$(find "${gitRepos."tegra/gst-src/gst-nvunixfd"}/gst-nvunixfd" -name '*.c')" \
        "-lnvbufsurface -lnvbufsurftransform -lcuda -lcudart -lpthread -ldl"

      buildGstShared "$CC" lib/gstreamer-1.0/libgstnvipcpipeline.so \
        "$gstBasePkgs" \
        "-DEXPLICITLY_ADDED=1 -DGETTEXT_PACKAGE=1 -DHAVE_UNISTD_H -DHAVE_IPC_TARGET_NV=1 -I${gitRepos."tegra/gst-src/gst-nvipcpipeline"} -I${gitRepos."tegra/gst-src/gst-nvipcpipeline"}/gst-nvipcpipeline" \
        "$(find "${gitRepos."tegra/gst-src/gst-nvipcpipeline"}/gst-nvipcpipeline" -name '*.c')" \
        "-lnvbufsurface -lnvbufsurftransform -lpthread"
    ''}

    # gst-jpeg
    gstJpegDir="${gitRepos."tegra/gst-src/gst-jpeg"}/gstjpeg_src"
    buildGstShared "$CC" lib/gstreamer-1.0/libgstnvjpeg.so \
      "gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0 glib-2.0" \
      "-DUSE_TARGET_TEGRA -DGETTEXT_PACKAGE=\"gst-plugins-good-1.0\" -DPACKAGE=\"gst-plugins-good\" -DVERSION=\"1.14.5\" -DGST_PACKAGE_NAME=\"GStreamer\" -DGST_PACKAGE_ORIGIN=\"http://gstreamer.net\" -DGST_LICENSE=\"LGPL\" -I$gstJpegDir/nv_headers -I$gstJpegDir/gst-jpeg/gst-jpeg-1.0/gst-libs -I$gstJpegDir/gst-jpeg/gst-jpeg-1.0/ext/jpeg" \
      "$(find "$gstJpegDir/gst-jpeg/gst-jpeg-1.0/ext/jpeg" -name '*.c')" \
      "${if l4tAtLeast "38" then "-lnvmm_jpeg -lnvbufsurface" else "-lnvjpeg"} -lgstnvexifmeta"

    # gst-egl (libgstnvegl-1.0 + libgstnveglglessink)
    gstEglDir="${gitRepos."tegra/gst-src/gst-egl"}/gstegl_src/gst-egl"
    buildGstShared "$CC" lib/libgstnvegl-1.0.so.0 \
      "glib-2.0 gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0" \
      "-DHAVE_CONFIG_H -DG_THREADS_MANDATORY -DUSE_EGL_TEGRA -I$gstEglDir/pre-gen-source_64 -I$gstEglDir/gst-libs -I$gstEglDir/gst-libs/gst/egl -Wl,-soname,libgstnvegl-1.0.so.0" \
      "$gstEglDir/gst-libs/gst/egl/egl.c" \
      "-lEGL"

    for proto in \
      "presentation-time:${wayland-protocols}/share/wayland-protocols/stable/presentation-time/presentation-time.xml" \
      "xdg-shell:${wayland-protocols}/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml" \
      "ivi-application:${iviApplicationXml}"
    do
      name="''${proto%%:*}"
      xml="''${proto#*:}"
      wayland-scanner client-header "$xml" "$gstBuildDir/$name-client-protocol.h"
      wayland-scanner private-code "$xml" "$gstBuildDir/$name-protocol.c"
    done

    buildGstShared "$CC" lib/gstreamer-1.0/libgstnveglglessink.so \
      "glib-2.0 gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0 wayland-client wayland-egl" \
      "-Wno-int-conversion -include gst/video/video.h -DHAVE_CONFIG_H -DG_THREADS_MANDATORY -DUSE_EGL_TEGRA -DUSE_EGL_WAYLAND -DUSE_EGL_X11 -I$gstBuildDir -I$gstEglDir/pre-gen-source_64 -I$gstEglDir/gst-libs -I$gstEglDir/gst-libs/gst/egl -I$gstEglDir" \
      "$(find "$gstBuildDir" "$gstEglDir/ext/eglgles" -name '*.c')" \
      "lib/libgstnvegl-1.0.so.0 -lnvbufsurface -lGLESv2 -lEGL -lX11 -lm -lcuda -lcudart"

    # nvgstapps
    nvGstAppsDir="${gitRepos."tegra/gst-src/nvgstapps"}/nvgstapps_src/nvgst_sample_apps"
    $CC -O2 -Wl,--as-needed \
      -I"$nvGstAppsDir/nvgstcapture-1.0" \
      $(pkg-config --cflags gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 x11 xext) \
      "$nvGstAppsDir"/nvgstcapture-1.0/*.c \
      $(pkg-config --libs gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 x11 xext) -ldl \
      -o bin/nvgstcapture-1.0

    $CC -O2 -Wl,--as-needed \
      -I"$nvGstAppsDir/nvgstplayer-1.0" \
      $(pkg-config --cflags gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 x11 xext alsa) \
      "$nvGstAppsDir"/nvgstplayer-1.0/*.c \
      $(pkg-config --libs gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 x11 xext alsa) \
      -o bin/nvgstplayer-1.0

    ${lib.optionalString (l4tAtLeast "36") ''
      $CC -O2 -Wl,--as-needed \
        $(pkg-config --cflags gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 gstreamer-app-1.0 x11) \
        "$nvGstAppsDir"/nvgstipctestapp-1.0/*.c \
        $(pkg-config --libs gstreamer-1.0 gstreamer-pbutils-1.0 gstreamer-video-1.0 gstreamer-app-1.0 x11) -lm \
        -o bin/nvgstipctestapp-1.0
    ''}

    rm -rf "$gstBuildDir"
  '';
}
