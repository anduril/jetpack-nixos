{ cuda-test
, cudnn-test
, cupti-test
, cudaPackages
, lib
, multimedia-test
, vpi-test
, writeShellApplication
}:
writeShellApplication {
  name = "combined-test";
  text = ''
    gpu_tests() {
      echo "====="
      echo "Running CUDA test"
      echo "====="
      ${cuda-test}/bin/cuda-test

      echo "====="
      echo "Running CUDNN test"
      echo "====="
      ${cudnn-test}/bin/cudnn-test

      echo "====="
      echo "Running CUPTI test"
      echo "====="
      ${cupti-test}/bin/cupti-test

      echo "====="
      echo "Running TensorRT test"
      echo "====="
      ${lib.getExe cudaPackages.tensorrt-samples.passthru.testers.sample_onnx_mnist.default}
    }

    # The IGX Thor devkit has two CUDA devices: CUDA enumerates the RTX PRO 6000 dGPU as 0 and the Thor iGPU as 1.
    if grep -q "nvidia,p3740-0002+p3834-0008" /proc/device-tree/compatible; then
      for device in 0 1; do
        echo "====="
        echo "Running GPU tests on CUDA device $device"
        echo "====="
        CUDA_VISIBLE_DEVICES=$device gpu_tests
      done
    else
      gpu_tests
    fi

    echo "====="
    echo "Running Multimedia test"
    echo "====="
    ${multimedia-test}/bin/multimedia-test

    echo "====="
    echo "Running VPI test"
    echo "====="
    ${vpi-test}/bin/vpi-test
  '';
}
