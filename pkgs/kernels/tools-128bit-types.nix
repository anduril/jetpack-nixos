# Linux 7.3 UAPI headers (shipped by newer glibc) use __u128 in arm64's
# asm/sigcontext.h, which the kernel's tools/include/linux/types.h only defines
# from 7.3 onwards. Without this, tools such as resolve_btfids fail to build.
{ fetchpatch }:
{
  name = "tools: linux/types.h: Add 128-bit integer types for arm64 UAPI structures";
  patch = fetchpatch {
    name = "tools-add-128-bit-integer-types-for-aarch64.patch";
    url = "https://github.com/torvalds/linux/commit/10a47fb67340bca274276faf855d7d460afd9a7a.patch";
    hash = "sha256-w6ZnvodW2kS3bqtZVvVN5qDt1Zc7fJvnywki3MBsER0=";
  };
}
