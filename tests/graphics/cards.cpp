// What a program does with Direct3D's Linux version: for each graphics card, it fills memory there and reads it back, waits
// in all ways, and shares memory with another process.
#include <wsl/winadapter.h>
#include <directx/d3d12.h>
#include <directx/dxcore.h>
#include <directx/dxcore_interface.h>
#include <dxguids/dxguids.h>
#include <wsl/wrladapter.h>
#include <initializer_list>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <unistd.h>
using Microsoft::WRL::ComPtr;

static const char *card;
static bool says(const char *what, bool is_right) { printf("%s, %s: %s\n", card, what, is_right ? "fine" : "wrong"); fflush(stdout); return is_right; }
#define TRY(what) { HRESULT r = (what); if (FAILED(r)) { printf("%s: %s gives %08x: wrong\n", card, #what, (unsigned)r); return false; } }

static const UINT64 SIZE = 64 << 20;
static const UINT VALUE = 0x12345678;

// A device with one list of commands.
struct Work {
    ComPtr<ID3D12Device> device; ComPtr<ID3D12CommandQueue> queue; ComPtr<ID3D12CommandAllocator> room; ComPtr<ID3D12GraphicsCommandList> list; ComPtr<ID3D12Fence> fence;
    bool open(IUnknown *adapter) {
        D3D12_COMMAND_QUEUE_DESC q = {};
        TRY(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)));
        TRY(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)));
        TRY(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&room)));
        TRY(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, room.Get(), nullptr, IID_PPV_ARGS(&list)));
        TRY(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
        return true;
    }
    bool memory(D3D12_HEAP_TYPE type, D3D12_HEAP_FLAGS flags, D3D12_RESOURCE_STATES state, ComPtr<ID3D12Resource> &to) {
        D3D12_HEAP_PROPERTIES heap = {type};
        D3D12_RESOURCE_DESC d = {D3D12_RESOURCE_DIMENSION_BUFFER, 0, SIZE, 1, 1, 1, DXGI_FORMAT_UNKNOWN, {1, 0}, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, type == D3D12_HEAP_TYPE_DEFAULT ? D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS : D3D12_RESOURCE_FLAG_NONE};
        TRY(device->CreateCommittedResource(&heap, flags, &d, state, nullptr, IID_PPV_ARGS(&to)));
        return true;
    }
    bool run(UINT64 number) {
        TRY(list->Close());
        ID3D12CommandList *all[] = {list.Get()};
        queue->ExecuteCommandLists(1, all);
        TRY(queue->Signal(fence.Get(), number));
        return true;
    }
    bool is_filled(ID3D12Resource *memory) {
        UINT *at; size_t right = 0;
        TRY(memory->Map(0, nullptr, (void **)&at));
        for (size_t n = 0; n < SIZE / 4; n++) right += at[n] == VALUE;
        memory->Unmap(0, nullptr);
        return right == SIZE / 4;
    }
};

static bool fills(Work &work, ComPtr<ID3D12Resource> &on) {
    ComPtr<ID3D12Resource> back; ComPtr<ID3D12DescriptorHeap> shown, hidden;
    if (!work.memory(D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_SHARED, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, on) || !work.memory(D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, back)) return false;
    D3D12_DESCRIPTOR_HEAP_DESC h = {D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
    TRY(work.device->CreateDescriptorHeap(&h, IID_PPV_ARGS(&shown)));
    h.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
    TRY(work.device->CreateDescriptorHeap(&h, IID_PPV_ARGS(&hidden)));
    D3D12_UNORDERED_ACCESS_VIEW_DESC v = {}; v.Format = DXGI_FORMAT_R32_UINT; v.ViewDimension = D3D12_UAV_DIMENSION_BUFFER; v.Buffer.NumElements = SIZE / 4;
    for (auto heap : {shown.Get(), hidden.Get()}) work.device->CreateUnorderedAccessView(on.Get(), nullptr, &v, heap->GetCPUDescriptorHandleForHeapStart());
    work.list->SetDescriptorHeaps(1, shown.GetAddressOf());
    const UINT value[4] = {VALUE};
    work.list->ClearUnorderedAccessViewUint(shown->GetGPUDescriptorHandleForHeapStart(), hidden->GetCPUDescriptorHandleForHeapStart(), on.Get(), value, 0, nullptr);
    D3D12_RESOURCE_BARRIER b = {}; b.Transition = {on.Get(), 0, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE};
    work.list->ResourceBarrier(1, &b);
    work.list->CopyBufferRegion(back.Get(), 0, on.Get(), 0, SIZE);
    if (!work.run(1)) return false;
    TRY(work.fence->SetEventOnCompletion(1, nullptr));
    return work.is_filled(back.Get());
}

static volatile sig_atomic_t rings;
static void ring(int) { rings++; }
static void *later(void *fence) { usleep(150000); ((ID3D12Fence *)fence)->Signal(7); return 0; }

// Signals arrive during a wait, which must neither lose them nor end too early.
static bool waits_on(Work &work) {
    struct sigaction action = {}; action.sa_handler = ring; action.sa_flags = SA_RESTART; sigaction(SIGALRM, &action, 0);
    itimerval each = {{0, 10000}, {0, 10000}}, none = {};
    pthread_t thread; pthread_create(&thread, 0, later, work.fence.Get());
    rings = 0; setitimer(ITIMER_REAL, &each, 0);
    HRESULT r = work.fence->SetEventOnCompletion(7, nullptr);
    setitimer(ITIMER_REAL, &none, 0);
    bool is_done = work.fence->GetCompletedValue() >= 7;
    pthread_join(thread, 0);
    return SUCCEEDED(r) && is_done && rings >= 5;
}

// An eventfd stands for an event of Windows'.
static bool tells(Work &work) {
    int event = eventfd(0, 0); pollfd p = {event, POLLIN, 0};
    TRY(work.fence->SetEventOnCompletion(9, (HANDLE)(intptr_t)event));
    bool is_early = poll(&p, 1, 50) != 0;
    TRY(work.queue->Signal(work.fence.Get(), 9));
    uint64_t count = 0;
    bool came = poll(&p, 1, 5000) == 1 && read(event, &count, 8) == 8;
    close(event);
    return !is_early && came && count == 1;
}

static void send_number(int to, int number) {
    char byte = 0, room[CMSG_SPACE(sizeof number)] = {}; iovec data = {&byte, 1};
    msghdr m = {}; m.msg_iov = &data; m.msg_iovlen = 1; m.msg_control = room; m.msg_controllen = sizeof room;
    cmsghdr *c = CMSG_FIRSTHDR(&m); c->cmsg_level = SOL_SOCKET; c->cmsg_type = SCM_RIGHTS; c->cmsg_len = CMSG_LEN(sizeof number); memcpy(CMSG_DATA(c), &number, sizeof number);
    sendmsg(to, &m, 0);
}
static int get_number(int from) {
    char byte, room[CMSG_SPACE(sizeof(int))]; iovec data = {&byte, 1}; int number = -1;
    msghdr m = {}; m.msg_iov = &data; m.msg_iovlen = 1; m.msg_control = room; m.msg_controllen = sizeof room;
    if (recvmsg(from, &m, 0) == 1 && CMSG_FIRSTHDR(&m)) memcpy(&number, CMSG_DATA(CMSG_FIRSTHDR(&m)), sizeof number);
    return number;
}

static ComPtr<IDXCoreAdapterList> list_cards() {
    ComPtr<IDXCoreAdapterFactory> factory; ComPtr<IDXCoreAdapterList> list;
    if (SUCCEEDED(DXCoreCreateAdapterFactory(IID_PPV_ARGS(&factory)))) factory->CreateAdapterList(1, &DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE, IID_PPV_ARGS(&list));
    return list;
}

// Another process reads what this one's card has in its memory.
static bool is_seen_there(IUnknown *adapter, int number) {
    Work work; ComPtr<ID3D12Resource> on, back;
    if (!work.open(adapter)) return false;
    TRY(work.device->OpenSharedHandle((HANDLE)(intptr_t)number, IID_PPV_ARGS(&on)));
    if (!work.memory(D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, back)) return false;
    work.list->CopyBufferRegion(back.Get(), 0, on.Get(), 0, SIZE);
    if (!work.run(1)) return false;
    TRY(work.fence->SetEventOnCompletion(1, nullptr));
    return work.is_filled(back.Get());
}
static bool shares(Work &work, ID3D12Resource *on, int to, pid_t other) {
    HANDLE handle = 0;
    TRY(work.device->CreateSharedHandle(on, nullptr, GENERIC_ALL, nullptr, &handle));
    send_number(to, (int)(intptr_t)handle);
    close((int)(intptr_t)handle);
    int status = 1;
    return waitpid(other, &status, 0) == other && status == 0;
}

static int one_card(unsigned n) {
    int ends[2]; socketpair(AF_UNIX, SOCK_STREAM, 0, ends);
    // Before anything of Direct3D is there, which doesn't survive in a copy of the process.
    pid_t other = fork();
    ComPtr<IDXCoreAdapterList> list = list_cards();
    ComPtr<IDXCoreAdapter> adapter; char name[200] = "?"; bool is_hardware = false;
    if (!list || FAILED(list->GetAdapter(n, IID_PPV_ARGS(&adapter)))) return 1;
    adapter->GetProperty(DXCoreAdapterProperty::DriverDescription, sizeof name, name);
    adapter->GetProperty(DXCoreAdapterProperty::IsHardware, sizeof is_hardware, &is_hardware);
    card = name;
    if (other == 0) { int number = get_number(ends[1]); close(ends[0]); _exit(number >= 0 && !is_seen_there(adapter.Get(), number)); }
    close(ends[1]);
    Work work; ComPtr<ID3D12Resource> on;
    bool is_right = says("opening it", work.open(adapter.Get())) && says("filling memory", fills(work, on));
    if (is_right) is_right = says("signals during a wait", waits_on(work)) & says("an eventfd", tells(work)) & says("sharing memory with another process", shares(work, on.Get(), ends[0], other));
    return !is_right;
}

int main() {
    unsigned count;
    { int ends[2]; if (pipe(ends)) return 1; if (fork() == 0) { ComPtr<IDXCoreAdapterList> list = list_cards(); count = list ? list->GetAdapterCount() : 0; (void)!write(ends[1], &count, sizeof count); _exit(0); } (void)!read(ends[0], &count, sizeof count); wait(0); }
    printf("%u cards\n", count); fflush(stdout);
    int wrong = count == 0;
    for (unsigned n = 0; n < count; n++) { pid_t one = fork(); int status; if (one == 0) _exit(one_card(n)); waitpid(one, &status, 0); if (status) { wrong = 1; printf("card %u ended with %x: wrong\n", n, status); } }
    return wrong;
}
