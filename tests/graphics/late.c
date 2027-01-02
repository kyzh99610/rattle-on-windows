// A thread unloads Direct3D before it ends. Windows' library still wants to hear of the end, so in WSL this crashes.
#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>

static void *work(void *unused) {
    const unsigned id[] = {0x189819f1, 0x4b571db6, 0x211854be, 0xf7859b33}; // ID3D12Device
    void *library = dlopen("libd3d12.so", RTLD_NOW), *device = 0;
    if (!library) { puts(dlerror()); return 0; }
    ((int (*)(void *, int, const void *, void **))dlsym(library, "D3D12CreateDevice"))(0, 0xb000, id, &device);
    if (device) (*(unsigned (***)(void *))device)[2](device); // Release
    dlclose(library);
    return library;
}

int main(void) {
    pthread_t thread; void *library = 0;
    pthread_create(&thread, 0, work, 0);
    pthread_join(thread, &library);
    printf("unloading Direct3D in a thread: %s\n", library ? "fine" : "wrong");
    return !library;
}
