/* CPU backing for the VRAM scatter workload. VMM calls enforce the configured
 * minimum allocation unit. Ordinary CUDA copies use host memory. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MIB (1024UL * 1024UL)
static int vmm_mapped;
static const void *gemm_output;
static void *prior_result;
static size_t prior_size;
static size_t unit(void) { return strtoul(getenv("TEST_GRAN_MIB"), NULL, 10) * MIB; }
int cuInit(unsigned f) { return f != 0; }
int cuDeviceGet(int *dev, int ordinal) { *dev = ordinal; return 0; }
int cuCtxCreate_v2(void **ctx, unsigned f, int dev) { *ctx = (void *)1; return dev != 0 || f != 0; }
int cuCtxDestroy_v2(void *ctx) { return ctx == NULL; }
int cuCtxSynchronize(void) { return 0; }
int cuMemGetInfo_v2(size_t *available, size_t *total) { *available = *total = 128 * MIB; return 0; }
int cuMemAlloc_v2(uint64_t *dev, size_t n) { *dev = (uintptr_t)calloc(1, n); return *dev == 0; }
int cuMemFree_v2(uint64_t dev) { free((void *)(uintptr_t)dev); return 0; }
int cuMemcpyHtoD_v2(uint64_t dst, const void *src, size_t n) { memcpy((void *)(uintptr_t)dst, src, n); return 0; }
int cuMemcpyDtoH_v2(void *dst, uint64_t src, size_t n) {
    const void *data = (const void *)(uintptr_t)src;
    const char *mode = getenv("TEST_VMM_GEMM_COPY");
    if (mode && data == gemm_output && strcmp(mode, "previous") == 0) {
        if (vmm_mapped) {
            if (!prior_result || n != prior_size) return 1;
            memcpy(dst, prior_result, n);
            free(prior_result);
            prior_result = NULL;
            return 0;
        }
        free(prior_result);
        prior_result = malloc(n);
        if (!prior_result) return 1;
        prior_size = n;
        memcpy(prior_result, data, n);
    }
    if (mode && data == gemm_output && vmm_mapped) {
        if (strcmp(mode, "skip") == 0) return 0;
        if (strcmp(mode, "miss_page") == 0) {
            size_t start = n / 4, end = start + 4096;
            memcpy(dst, data, start);
            memcpy((char *)dst + end, (const char *)data + end, n - end);
            return 0;
        }
    }
    memcpy(dst, data, n);
    return 0;
}
int cuMemcpyDtoD_v2(uint64_t dst, uint64_t src, size_t n) { memmove((void *)(uintptr_t)dst, (void *)(uintptr_t)src, n); return 0; }
int cuMemGetAllocationGranularity(size_t *gran, const int *props, unsigned option) {
    if (props[0] != 1 || props[2] != 1 || props[3] != 0 || option != 0) return 1;
    *gran = unit(); return 0;
}
int cuMemCreate(uint64_t *handle, size_t n, const void *prop, uint64_t flags) {
    (void)prop; (void)flags;
    if (n % unit()) return 1;
    *handle = n; return 0;
}
int cuMemAddressReserve(uint64_t *out, size_t n, size_t align, uint64_t addr, uint64_t flags) {
    (void)addr; (void)flags;
    void *ptr = NULL;
    if (posix_memalign(&ptr, align ? align : unit(), n)) return 1;
    *out = (uintptr_t)ptr; return 0;
}
int cuMemMap(uint64_t addr, size_t n, size_t offset, uint64_t handle, uint64_t flags) {
    vmm_mapped = 1;
    return addr % unit() != 0 || n != handle || offset != 0 || flags != 0;
}
int cuMemSetAccess(uint64_t addr, size_t n, const void *desc, size_t count) {
    return addr == 0 || n == 0 || desc == NULL || count != 1;
}
int cuMemUnmap(uint64_t addr, size_t n) { return addr == 0 || n % unit() != 0; }
int cuMemAddressFree(uint64_t addr, size_t n) { (void)n; free((void *)(uintptr_t)addr); return 0; }
int cuMemRelease(uint64_t handle) { return handle == 0; }
int cublasCreate_v2(void **handle) { *handle = (void *)1; return 0; }
int cublasDestroy_v2(void *handle) { return handle == NULL; }
int cublasSgemm_v2(void *handle, int ta, int tb, int m, int n, int k, const float *alpha,
                   const float *a, int lda, const float *b, int ldb, const float *beta, float *c, int ldc) {
    if (!handle || ta || tb || *alpha != 1 || *beta != 0) return 1;
    gemm_output = c;
    for (int col = 0; col < n; ++col) {
        for (int row = 0; row < m; ++row) c[col * ldc + row] = 0;
        for (int inner = 0; inner < k; ++inner)
            for (int row = 0; row < m; ++row)
                c[col * ldc + row] += a[inner * lda + row] * b[col * ldb + inner];
    }
    return 0;
}
