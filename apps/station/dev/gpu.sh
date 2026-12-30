#!/bin/bash
# The GPU inside the tool sandbox: compute (HIP or CUDA), video encoding (VAAPI) and Vulkan, then the same under a
# memory limit. Runs on the host, not in the development container: it needs the real GPU and the user's systemd.
# Occupies the GPU for a minute; checks whose programs are not installed are skipped.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked -q
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
unset VERSO_PROFILE VERSO_DATA_DIR VERSO_TOOL_READ VERSO_TOOL_WRITE; T=$(mktemp -d); cd "$T"
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$T"' EXIT
export VERSO_CONFIG="$T/c.json"
bad() { echo "FAIL: gpu: $1"; cat log 2>/dev/null; exit 1; }
mkdir pkg

cat >pkg/add.cu <<'CU'
#include <cstdio>
#ifdef __HIP__
#include <hip/hip_runtime.h>
#define gpuMallocManaged hipMallocManaged
#define gpuDeviceSynchronize hipDeviceSynchronize
#else
#define gpuMallocManaged cudaMallocManaged
#define gpuDeviceSynchronize cudaDeviceSynchronize
#endif
__global__ void add(const float* a, const float* b, float* c, int n) {
    int i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < n) c[i] = a[i] + b[i];
}
int main() {
    const int n = 1 << 24;
    float *a, *b, *c;
    if (gpuMallocManaged(&a, n * 4) || gpuMallocManaged(&b, n * 4) || gpuMallocManaged(&c, n * 4)) return 1;
    for (int i = 0; i < n; i++) { a[i] = i; b[i] = 2.0f * i; }
    add<<<n / 256, 256>>>(a, b, c, n);
    if (gpuDeviceSynchronize()) return 1;
    for (int i = 0; i < n; i++) if (c[i] != 3.0f * i) return 1;
    printf("added %d floats on the GPU\n", n);
}
CU
if command -v hipcc >/dev/null; then hipcc -x hip -O2 pkg/add.cu -o pkg/add
elif command -v nvcc >/dev/null; then nvcc -O2 pkg/add.cu -o pkg/add; fi
[ ! -e pkg/add ] || pkg/add >/dev/null || bad "the compute check fails even without the sandbox"

cat >pkg/verso.json <<'JSON'
{"schema_version": 1, "id": "test/gpu", "version": "1.0.0", "title": "GPU", "summary": "GPU in the sandbox", "input": [],
 "executor": {"type": "process", "command": "bash", "args": ["{package}/run.sh", "{package}", "{output}"]}}
JSON
cat >pkg/run.sh <<'SH'
pkg=$1; out=$2; render=$(ls /dev/dri/renderD* 2>/dev/null | head -1)
check() {
    local name=$1 program=$2; shift 2
    if ! command -v "$program" >/dev/null; then echo "skip $name"
    elif "$@" >"$out/$name.log" 2>&1; then echo "ok   $name"
    else echo "FAIL $name"; fi >>"$out/report.txt"
}
check compute "$pkg/add" "$pkg/add"
check rocm rocminfo bash -c 'rocminfo | grep -q "Name: *gfx"'
check cuda nvidia-smi nvidia-smi -L
[ -z "$render" ] || check vaapi ffmpeg ffmpeg -v error -vaapi_device "$render" -f lavfi -i testsrc2=size=1920x1080 -t 2 \
    -vf format=nv12,hwupload -c:v h264_vaapi -y "$out/clip.mp4"
check vulkan ffmpeg bash -c 'ffmpeg -v verbose -init_hw_device vulkan -f lavfi -i nullsrc -t 0.1 -f null - 2>&1 | grep "selected:.*(discrete\|integrated)"'
SH

# Prints the report of one run under the given server flags.
report() {
    verso-station --listen 127.0.0.1:8798 --data-dir data "$@" 2>log & SERVER=$!
    for _ in $(seq 50); do curl -fs 127.0.0.1:8798/health >/dev/null && break; sleep 0.1; done
    verso profile add l --url http://127.0.0.1:8798 --token-file data/token --admin-token-file data/admin-token >/dev/null 2>&1 || true
    verso profile use l >/dev/null
    verso tools install pkg >/dev/null 2>&1 || true; verso tools activate test/gpu --version 1.0.0 >/dev/null
    local run; run=$(verso runs create test/gpu --input <(echo '{}') 2>/dev/null)
    verso runs wait "$run" --timeout 5m --json >run.json 2>/dev/null || bad "the run did not finish"
    rm -f report.txt; verso artifacts download "$(jq -r '.artifacts[] | select(.name == "report.txt") | .artifact_id' run.json)" --output report.txt >/dev/null
    kill $SERVER; wait $SERVER 2>/dev/null || true
    cat report.txt
}

report | tee all
! grep -q FAIL all || bad "a GPU check fails in the sandbox"
grep -q "^ok" all || bad "no GPU program to check"
# 192 MiB of managed memory and the encoder do not fit into 64 MiB: the limit covers what the GPU driver allocates.
if grep -q "ok   compute" all; then
    report --tool-memory 64M >limited
    grep -q "FAIL compute" limited || bad "the compute check passed under a 64 MiB limit"
fi
echo "ok  gpu: the GPU works in the sandbox, the memory limit applies to it"
