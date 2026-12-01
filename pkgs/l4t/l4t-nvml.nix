{ buildFromDebs
, l4t-3d-core
, l4t-core
, l4tAtLeast
, lib
,
}:
buildFromDebs {
  pname = "nvidia-l4t-nvml";
  # libnvidia-ml needs libnvidia-rmapi-tegra, which is in l4t-3d-core from r39.2.2.
  buildInputs = [ l4t-core ] ++ lib.optional (l4tAtLeast "39.2.2") l4t-3d-core;
  # nvidia-smi will dlopen libnvidia-ml.so.1
  appendRunpaths = [ "${placeholder "out"}/lib" ];
}
