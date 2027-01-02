// Calculates on NVIDIA's card with CUDA. Its small program is written in the card's own assembly, so nothing else is needed.
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

static const char *code = ".version 7.0\n.target sm_50\n.address_size 64\n"
    ".visible .entry add(.param .u64 a, .param .u32 by) {\n"
    "  .reg .u32 %i, %g, %n, %v, %b; .reg .u64 %p, %o;\n"
    "  ld.param.u64 %p, [a]; ld.param.u32 %b, [by];\n"
    "  mov.u32 %i, %tid.x; mov.u32 %g, %ctaid.x; mov.u32 %n, %ntid.x;\n"
    "  mad.lo.u32 %i, %g, %n, %i; mul.wide.u32 %o, %i, 4; add.u64 %p, %p, %o;\n"
    "  ld.global.u32 %v, [%p]; mad.lo.u32 %v, %v, 3, %b; st.global.u32 [%p], %v; ret;\n}";
enum { COUNT = 16 << 20 };
#define DO(name, ...) { int (*f)() = (int (*)())dlsym(library, name); int r = f ? f(__VA_ARGS__) : -1; if (r) { printf("CUDA, %s gives %d: wrong\n", name, r); return 1; } }

int main(void) {
    void *library = dlopen("libcuda.so.1", RTLD_NOW); if (!library) { puts(dlerror()); return 1; }
    int device; char card[100]; void *context, *module, *kernel; unsigned long long at;
    unsigned *own = malloc(COUNT * 4ul), by = 7; void *args[] = {&at, &by};
    for (unsigned n = 0; n < COUNT; n++) own[n] = n;
    DO("cuInit", 0) DO("cuDeviceGet", &device, 0) DO("cuDeviceGetName", card, 100, device) DO("cuCtxCreate_v2", &context, 0, device)
    DO("cuModuleLoadData", &module, code) DO("cuModuleGetFunction", &kernel, module, "add")
    DO("cuMemAlloc_v2", &at, COUNT * 4ul) DO("cuMemcpyHtoD_v2", at, own, COUNT * 4ul)
    DO("cuLaunchKernel", kernel, COUNT / 256, 1, 1, 256, 1, 1, 0, (void *)0, args, (void *)0) DO("cuCtxSynchronize")
    DO("cuMemcpyDtoH_v2", own, at, COUNT * 4ul) DO("cuMemFree_v2", at) DO("cuCtxDestroy_v2", context)
    unsigned right = 0; for (unsigned n = 0; n < COUNT; n++) right += own[n] == n * 3 + 7;
    printf("calculating with CUDA on %s: %s\n", card, right == COUNT ? "fine" : "wrong");
    return right != COUNT;
}
