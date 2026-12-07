// Native, live desktop glass for Windows 11. Background visuals remain on
// the GPU; there is no screen capture, pixel readback, injected process or
// global setting change. CSS supplies the theme tint above this material.
// DWM shared-visual ABI reference: ADeltaX, "DWM Thumbnails. But with
// IDCompositionVisual." (2021). This is an independently implemented host.
#define NOMINMAX
#include <windows.h>
#include <commctrl.h>
#include <dwmapi.h>
#include <dcomp.h>
#include <d3d11.h>
#include <dxgi.h>
#include <winternl.h>
#include <wrl/client.h>
// Placement-new only. <new> also instantiates exception classes and forces
// the C++ standard-library DLL into an otherwise native/Rust executable.
#include <vcruntime_new.h>
#include <string.h>

namespace {
using Microsoft::WRL::ComPtr;
constexpr UINT_PTR SUBCLASS_ID = 0x5642474c;
constexpr UINT_PTR TIMER_ID = 0x56424754;
// GetWindowSubclass is ordinal-only in the System32 comctl32 5.82 loaded
// by manifest-less Rust integration tests. Use an HWND-owned property for
// identity/lifetime instead of introducing that named loader dependency.
constexpr wchar_t BACKDROP_PROPERTY[] = L"VibeShell.LiveGpuBackdrop.5642474c";
constexpr float BLUR_DIP = 18.0f;
using CreateShared = HRESULT(WINAPI*)(HWND, void*, void**, HTHUMBNAIL*);
using CreateWindowShared = HRESULT(WINAPI*)(HWND, HWND, DWORD, DWM_THUMBNAIL_PROPERTIES*, void*, void**, HTHUMBNAIL*);
using UpdateShared = HRESULT(WINAPI*)(HTHUMBNAIL, HWND*, DWORD, HWND*, DWORD, RECT*, SIZE*, DWORD);
struct CompositionAttribute { int attribute; void* data; SIZE_T size; };
using SetAttribute = BOOL(WINAPI*)(HWND, CompositionAttribute*);
using GetAttribute = BOOL(WINAPI*)(HWND, CompositionAttribute*);

// Reusable Win32 allocations avoid introducing an MSVCP140 / C++ exception
// runtime requirement into an otherwise standalone Rust desktop executable.
struct WindowList {
    HWND* data = nullptr;
    SIZE_T count = 0, capacity = 0;
    WindowList() = default;
    WindowList(const WindowList&) = delete;
    WindowList& operator=(const WindowList&) = delete;
    ~WindowList() { if (data) HeapFree(GetProcessHeap(), 0, data); }
    void clear() noexcept { count = 0; }
    bool push(HWND hwnd) noexcept {
        if (count == capacity) {
            if (capacity >= 65536) return false;
            const SIZE_T next = capacity ? capacity * 2 : 32;
            void* buffer = data ? HeapReAlloc(GetProcessHeap(), 0, data, next * sizeof(HWND))
                : HeapAlloc(GetProcessHeap(), 0, next * sizeof(HWND));
            if (!buffer) return false;
            data = static_cast<HWND*>(buffer); capacity = next;
        }
        data[count++] = hwnd; return true;
    }
    bool equals(const WindowList& other) const noexcept {
        return count == other.count && (!count || memcmp(data, other.data, count * sizeof(HWND)) == 0);
    }
    void swap(WindowList& other) noexcept {
        const auto old_data = data; const auto old_count = count; const auto old_capacity = capacity;
        data = other.data; count = other.count; capacity = other.capacity;
        other.data = old_data; other.count = old_count; other.capacity = old_capacity;
    }
};

struct Api {
    CreateShared create = nullptr;
    UpdateShared update = nullptr;
    CreateWindowShared create_window = nullptr;
    SetAttribute set = nullptr;
    GetAttribute get = nullptr;
    HMODULE d3d_module = nullptr, dcomp_module = nullptr;
    decltype(&D3D11CreateDevice) create_device = nullptr;
    decltype(&DCompositionCreateDevice3) create_composition = nullptr;

    ~Api() {
        // Backdrop releases all COM objects before this owner is destroyed.
        if (dcomp_module) FreeLibrary(dcomp_module);
        if (d3d_module) FreeLibrary(d3d_module);
    }
    bool load() noexcept {
        // These two private exports have different ABIs on old Windows.
        // Unknown future families must keep the documented system fallback.
        auto ntdll = GetModuleHandleW(L"ntdll.dll");
        using Version = LONG(WINAPI*)(PRTL_OSVERSIONINFOW);
        auto version = reinterpret_cast<Version>(GetProcAddress(ntdll, "RtlGetVersion"));
        RTL_OSVERSIONINFOW os{}; os.dwOSVersionInfoSize = sizeof(os);
        if (!version || version(&os) < 0 || os.dwBuildNumber < 22000 || os.dwBuildNumber >= 28000) return false;
        // System DLLs are already imported by the host. Do not load a DLL
        // through the current-directory search path or leak module handles.
        auto dwm = GetModuleHandleW(L"dwmapi.dll");
        auto user = GetModuleHandleW(L"user32.dll");
        create = reinterpret_cast<CreateShared>(GetProcAddress(dwm, MAKEINTRESOURCEA(163)));
        update = reinterpret_cast<UpdateShared>(GetProcAddress(dwm, MAKEINTRESOURCEA(164)));
        create_window = reinterpret_cast<CreateWindowShared>(GetProcAddress(dwm, MAKEINTRESOURCEA(147)));
        set = reinterpret_cast<SetAttribute>(GetProcAddress(user, "SetWindowCompositionAttribute"));
        get = reinterpret_cast<GetAttribute>(GetProcAddress(user, "GetWindowCompositionAttribute"));
        if (!create || !update || !create_window || !set) return false;
        // The GPU material is optional, including for headless CLI/test hosts.
        // Resolve the public device constructors only on a supported GUI path;
        // a missing constructor must select the system material, not make the
        // executable fail in the Windows loader before main().
        d3d_module = LoadLibraryExW(L"d3d11.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        dcomp_module = LoadLibraryExW(L"dcomp.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!d3d_module || !dcomp_module) return false;
        create_device = reinterpret_cast<decltype(create_device)>(GetProcAddress(d3d_module, "D3D11CreateDevice"));
        create_composition = reinterpret_cast<decltype(create_composition)>(GetProcAddress(dcomp_module, "DCompositionCreateDevice3"));
        return create_device && create_composition;
    }
};

bool effects_allowed() noexcept {
    HIGHCONTRASTW contrast{}; contrast.cbSize = sizeof(contrast);
    if (SystemParametersInfoW(SPI_GETHIGHCONTRAST, sizeof(contrast), &contrast, 0)
        && (contrast.dwFlags & HCF_HIGHCONTRASTON)) return false;
    BOOL reduce = FALSE;
    if (SystemParametersInfoW(SPI_GETDISABLEOVERLAPPEDCONTENT, 0, &reduce, 0) && reduce) return false;
    SYSTEM_POWER_STATUS power{};
    if (GetSystemPowerStatus(&power) && power.SystemStatusFlag == 1) return false;
    DWORD enabled = 1, bytes = sizeof(enabled);
    if (RegGetValueW(HKEY_CURRENT_USER,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        L"EnableTransparency", RRF_RT_REG_DWORD, nullptr, &enabled, &bytes) == ERROR_SUCCESS
        && enabled == 0) return false;
    return true;
}

struct Backdrop {
    explicit Backdrop(HWND h) : hwnd(h) {}
    // MSVC emits a deleting-destructor helper even for explicit destruction
    // at /Od. Keep that helper on the same allocator, not C++ operator delete.
    static void operator delete(void* memory) noexcept { HeapFree(GetProcessHeap(), 0, memory); }
    HWND hwnd;
    Api api;
    BOOL previous_preview_exclusion = FALSE;
    bool preview_changed = false, refreshing = false, visible = true, have_bounds = false;
    ULONGLONG policy_checked = 0, retry_after = 0;
    ULONGLONG source_signature = 0, fast_until = 0;
    UINT timer_interval = 100;
    RECT bounds{};
    RECT desktop{};
    POINT source_origin{};
    HWND shell = nullptr;
    RECT shell_bounds{};
    ULONGLONG shell_checked = 0;
    bool dark_material = false, have_theme = false;
    UINT dpi = 0;
    WindowList excluded, candidates;
    HTHUMBNAIL thumbnail = nullptr; // owned by scene, not DwmUnregisterThumbnail
    ComPtr<ID3D11Device> graphics;
    ComPtr<IDXGIDevice> dxgi;
    ComPtr<IDCompositionDesktopDevice> device;
    ComPtr<IDCompositionDevice3> effects;
    ComPtr<IDCompositionTarget> target;
    ComPtr<IDCompositionVisual2> root, scene, blurred, wallpaper;
    ComPtr<IDCompositionGaussianBlurEffect> blur;
    ComPtr<IDCompositionColorMatrixEffect> tone;

    ~Backdrop() {
        release_graph();
        if (preview_changed && IsWindow(hwnd)) {
            CompositionAttribute a{13, &previous_preview_exclusion, sizeof(BOOL)};
            api.set(hwnd, &a);
        }
    }
    void release_graph() noexcept {
        if (target) target->SetRoot(nullptr);
        if (device) device->Commit();
        root.Reset(); blurred.Reset(); scene.Reset(); wallpaper.Reset(); blur.Reset(); tone.Reset(); target.Reset();
        effects.Reset(); device.Reset(); dxgi.Reset(); graphics.Reset();
        thumbnail = nullptr; have_bounds = false; excluded.clear(); dpi = 0;
        shell = nullptr; shell_checked = 0; have_theme = false;
    }
    HRESULT create_graph() noexcept {
        HRESULT hr;
#define TRY_NATIVE(call) do { hr = (call); if (FAILED(hr)) return hr; } while (0)
        TRY_NATIVE(api.create_device(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
            &graphics, nullptr, nullptr));
        TRY_NATIVE(graphics.As(&dxgi));
        TRY_NATIVE(api.create_composition(dxgi.Get(), IID_PPV_ARGS(&device)));
        TRY_NATIVE(device.As(&effects));
        // Below the WebView, never over its text, controls or input surface.
        TRY_NATIVE(device->CreateTargetForHwnd(hwnd, FALSE, &target));
        TRY_NATIVE(device->CreateVisual(&root));
        TRY_NATIVE(device->CreateVisual(&blurred));
        TRY_NATIVE(api.create(hwnd, device.Get(), reinterpret_cast<void**>(scene.GetAddressOf()), &thumbnail));
        if (!scene || !thumbnail) return E_FAIL;
        TRY_NATIVE(effects->CreateGaussianBlurEffect(&blur));
        TRY_NATIVE(effects->CreateColorMatrixEffect(&tone));
        TRY_NATIVE(tone->SetClampOutput(TRUE));
        TRY_NATIVE(blur->SetBorderMode(D2D1_BORDER_MODE_HARD));
        TRY_NATIVE(blurred->AddVisual(scene.Get(), FALSE, nullptr));
        TRY_NATIVE(blurred->SetEffect(blur.Get()));
        TRY_NATIVE(root->AddVisual(blurred.Get(), FALSE, nullptr));
        TRY_NATIVE(root->SetEffect(tone.Get()));
        TRY_NATIVE(target->SetRoot(root.Get()));
#undef TRY_NATIVE
        return S_OK;
    }
    bool refresh_wallpaper(bool force) {
        const auto now = GetTickCount64();
        if (!force && now - shell_checked < 1000) return false;
        shell_checked = now;
        HWND current = GetShellWindow();
        RECT rect{};
        if (!current || !GetWindowRect(current, &rect)) {
            if (wallpaper) blurred->RemoveVisual(wallpaper.Get());
            wallpaper.Reset(); shell = nullptr; return true;
        }
        if (!force && current == shell && wallpaper && EqualRect(&rect, &shell_bounds)) return false;
        if (wallpaper) blurred->RemoveVisual(wallpaper.Get());
        wallpaper.Reset(); shell = current; shell_bounds = rect;
        const LONG width = rect.right - rect.left, height = rect.bottom - rect.top;
        if (width <= 0 || height <= 0) return true;
        DWM_THUMBNAIL_PROPERTIES properties{};
        properties.dwFlags = DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_VISIBLE
            | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | 0x04000000;
        properties.opacity = 255; properties.fVisible = TRUE;
        properties.fSourceClientAreaOnly = FALSE;
        properties.rcSource = properties.rcDestination = {0, 0, width, height};
        HTHUMBNAIL desktop_thumbnail = nullptr; // released with wallpaper
        const auto hr = api.create_window(hwnd, shell, 2, &properties, device.Get(),
            reinterpret_cast<void**>(wallpaper.GetAddressOf()), &desktop_thumbnail);
        if (FAILED(hr) || !wallpaper || FAILED(blurred->AddVisual(wallpaper.Get(), FALSE, scene.Get()))) {
            wallpaper.Reset();
        }
        // Explicitly behind the app windows. FALSE+NULL would put the
        // wallpaper ABOVE them: the null-reference ordering is surprising.
        return true;
    }

    HRESULT sync_material(bool force, bool& dirty) noexcept {
        BOOL dark = FALSE;
        const auto hr = DwmGetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark, sizeof(dark));
        const bool next = SUCCEEDED(hr) && dark;
        if (!force && have_theme && dark_material == next) return S_OK;
        // Like the macOS regular material, lift light glass and shade dark
        // glass independently of text opacity. Raw blur alone can put black
        // labels over black wallpaper, or white labels over a white window.
        const float gain = next ? 0.44f : 0.50f;
        const float lift = next ? 0.015f : 0.50f;
        D2D_MATRIX_5X4_F matrix{};
        matrix._11 = gain; matrix._22 = gain; matrix._33 = gain; matrix._44 = 1.0f;
        matrix._51 = lift; matrix._52 = lift; matrix._53 = lift;
        const auto result = tone->SetMatrix(matrix);
        if (SUCCEEDED(result)) { dark_material = next; have_theme = true; dirty = true; }
        return result;
    }
    HRESULT initialize() {
        if (!api.load()) return E_NOTIMPL;
        CompositionAttribute old{13, &previous_preview_exclusion, sizeof(BOOL)};
        // Windows can accept the write while rejecting the read for WCA13.
        // This is our newly created workspace HWND (default FALSE), not a
        // third-party window. Preserve a readable value when available.
        if (api.get) api.get(hwnd, &old);
        BOOL yes = TRUE;
        CompositionAttribute enable{13, &yes, sizeof(BOOL)};
        if (!api.set(hwnd, &enable)) return E_FAIL;
        preview_changed = true;
        HRESULT hr = create_graph();
        return SUCCEEDED(hr) ? refresh(true) : hr;
    }
    HRESULT refresh(bool force = false) {
        if (refreshing || (!force && (!IsWindowVisible(hwnd) || IsIconic(hwnd)))) return S_OK;
        refreshing = true;
        struct Guard { bool& value; ~Guard() { value = false; } } guard{refreshing};
        const auto now = GetTickCount64();
        if (!device) {
            if (now < retry_after) return S_OK;
            auto hr = create_graph();
            if (FAILED(hr)) return hr;
            force = true;
        }
        if (FAILED(graphics->GetDeviceRemovedReason())) return DXGI_ERROR_DEVICE_REMOVED;
        bool dirty = force;
        if (force || now - policy_checked >= 1000) {
            policy_checked = now;
            bool allowed = effects_allowed();
            if (allowed != visible || force) {
                const auto hr = target->SetRoot(allowed ? root.Get() : nullptr);
                if (FAILED(hr)) return hr;
                visible = allowed; dirty = true;
            }
        }
        if (!visible) return dirty ? device->Commit() : S_OK;
        const auto material_result = sync_material(force, dirty);
        if (FAILED(material_result)) return material_result;
        dirty = refresh_wallpaper(force) || dirty;
        RECT client{}; POINT origin{};
        if (!GetClientRect(hwnd, &client) || !ClientToScreen(hwnd, &origin)) return E_FAIL;
        RECT next{origin.x, origin.y, origin.x + client.right, origin.y + client.bottom};
        RECT screen{GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), 0, 0};
        SIZE size{GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)};
        screen.right = screen.left + size.cx; screen.bottom = screen.top + size.cy;
        if (size.cx <= 0 || size.cy <= 0 || client.right <= 0 || client.bottom <= 0) return S_OK;
        candidates.clear();
        struct Walk {
            HWND stop; WindowList* windows; bool failed = false; bool found = false;
            ULONGLONG signature = 14695981039346656037ull;
            void mix(ULONGLONG value) noexcept { signature = (signature ^ value) * 1099511628211ull; }
        } walk{hwnd, &candidates};
        // Never let this window (or a window above it) feed back into its own
        // background. In particular, a detached sibling must not recurse.
        EnumWindows([](HWND window, LPARAM data) -> BOOL {
            auto& scan = *reinterpret_cast<Walk*>(data);
            if (!scan.found) {
                if (!scan.windows->push(window)) { scan.failed = true; return FALSE; }
                if (window == scan.stop) scan.found = true;
                return TRUE;
            }
            DWORD cloaked = 0;
            RECT rect{};
            DwmGetWindowAttribute(window, DWMWA_CLOAKED, &cloaked, sizeof(cloaked));
            if (!IsWindowVisible(window) || IsIconic(window) || cloaked || !GetWindowRect(window, &rect)) {
                if (!scan.windows->push(window)) { scan.failed = true; return FALSE; }
            } else {
                // Shared surfaces update their pixels live, but their placement
                // needs an update when another HWND moves without changing z-order.
                scan.mix(reinterpret_cast<UINT_PTR>(window));
                scan.mix(static_cast<DWORD>(rect.left)); scan.mix(static_cast<DWORD>(rect.top));
                scan.mix(static_cast<DWORD>(rect.right)); scan.mix(static_cast<DWORD>(rect.bottom));
            }
            return TRUE;
        }, reinterpret_cast<LPARAM>(&walk));
        if (walk.failed) return E_OUTOFMEMORY;
        if (!walk.found) return E_FAIL;
        const bool source_moved = source_signature != walk.signature;
        if (have_bounds && (source_moved || !EqualRect(&bounds, &next))) fast_until = now + 200;
        if (force || !have_bounds || source_moved || !EqualRect(&desktop, &screen) || !excluded.equals(candidates)) {
            auto source = screen;
            auto hr = api.update(thumbnail, nullptr, 0, candidates.data,
                static_cast<DWORD>(candidates.count), &source, &size, 1);
            if (FAILED(hr)) return hr;
            source_origin = {source.left, source.top};
            desktop = screen; source_signature = walk.signature; excluded.swap(candidates); dirty = true;
        }
        const UINT current_dpi = GetDpiForWindow(hwnd);
        if (force || dpi != current_dpi) {
            const auto hr = blur->SetStandardDeviation(BLUR_DIP * (current_dpi ? current_dpi : 96u) / 96.0f);
            if (FAILED(hr)) return hr;
            dpi = current_dpi; dirty = true;
        }
        if (dirty || !have_bounds || !EqualRect(&bounds, &next)) {
            auto hr = scene->SetOffsetX(static_cast<float>(source_origin.x - origin.x));
            if (FAILED(hr)) return hr;
            hr = scene->SetOffsetY(static_cast<float>(source_origin.y - origin.y));
            if (FAILED(hr)) return hr;
            if (wallpaper) {
                hr = wallpaper->SetOffsetX(static_cast<float>(shell_bounds.left - origin.x));
                if (FAILED(hr)) return hr;
                hr = wallpaper->SetOffsetY(static_cast<float>(shell_bounds.top - origin.y));
                if (FAILED(hr)) return hr;
            }
            // Blur a larger source first, then clip. Clipping the source
            // before blur creates dark/white fringes around rounded windows.
            D2D_RECT_F clip{0, 0, static_cast<float>(client.right), static_cast<float>(client.bottom)};
            hr = root->SetClip(clip);
            if (FAILED(hr)) return hr;
            bounds = next; have_bounds = true; dirty = true;
        }
        return dirty ? device->Commit() : S_OK;
    }
    void tick(bool force = false) noexcept {
        if (SUCCEEDED(refresh(force))) {
            const UINT interval = GetTickCount64() < fast_until ? 16 : 100;
            if (interval != timer_interval && SetTimer(hwnd, TIMER_ID, interval, nullptr)) timer_interval = interval;
            return;
        }
        // Device/monitor changes must expose the existing system material,
        // never stale pixels, a transparent hole, or a crashed window.
        release_graph(); retry_after = GetTickCount64() + 2000;
    }
};

void destroy_backdrop(Backdrop* backdrop) noexcept {
    backdrop->~Backdrop();
    HeapFree(GetProcessHeap(), 0, backdrop);
}

LRESULT CALLBACK backdrop_proc(HWND hwnd, UINT message, WPARAM wp, LPARAM lp, UINT_PTR, DWORD_PTR data) {
    auto* backdrop = reinterpret_cast<Backdrop*>(data);
    if (message == WM_NCDESTROY) {
        KillTimer(hwnd, TIMER_ID); RemoveWindowSubclass(hwnd, backdrop_proc, SUBCLASS_ID);
        RemovePropW(hwnd, BACKDROP_PROPERTY);
        destroy_backdrop(backdrop);
        return DefSubclassProc(hwnd, message, wp, lp);
    }
    if (message == WM_TIMER && wp == TIMER_ID) { backdrop->tick(); return 0; }
    const LRESULT result = DefSubclassProc(hwnd, message, wp, lp);
    if (GetPropW(hwnd, BACKDROP_PROPERTY) != reinterpret_cast<HANDLE>(data)) return result;
    if (message == WM_WINDOWPOSCHANGED || message == WM_DPICHANGED || message == WM_DISPLAYCHANGE
        || message == WM_SETTINGCHANGE || message == WM_POWERBROADCAST || message == WM_THEMECHANGED) {
        backdrop->tick(message != WM_WINDOWPOSCHANGED);
    }
    return result;
}
} // namespace

// Called only on the HWND's UI thread. Allocation failures are HRESULTs;
// the shim needs no C++ exception runtime and does not throw across Rust.
extern "C" HRESULT vibeshell_attach_live_backdrop(HWND hwnd) noexcept {
    if (!IsWindow(hwnd) || GetWindowThreadProcessId(hwnd, nullptr) != GetCurrentThreadId()) return E_INVALIDARG;
    if (GetPropW(hwnd, BACKDROP_PROPERTY)) return S_OK;
    void* memory = HeapAlloc(GetProcessHeap(), 0, sizeof(Backdrop));
    if (!memory) return E_OUTOFMEMORY;
    auto* backdrop = new(memory) Backdrop(hwnd);
    const HRESULT hr = backdrop->initialize();
    if (FAILED(hr)) { destroy_backdrop(backdrop); return hr; }
    if (!SetPropW(hwnd, BACKDROP_PROPERTY, reinterpret_cast<HANDLE>(backdrop))) {
        destroy_backdrop(backdrop); return E_FAIL;
    }
    if (!SetWindowSubclass(hwnd, backdrop_proc, SUBCLASS_ID, reinterpret_cast<DWORD_PTR>(backdrop))) {
        RemovePropW(hwnd, BACKDROP_PROPERTY);
        destroy_backdrop(backdrop); return E_FAIL;
    }
    if (!SetTimer(hwnd, TIMER_ID, 100, nullptr)) {
        RemoveWindowSubclass(hwnd, backdrop_proc, SUBCLASS_ID);
        RemovePropW(hwnd, BACKDROP_PROPERTY);
        destroy_backdrop(backdrop); return E_FAIL;
    }
    // The window now owns the backing until WM_NCDESTROY.
    return S_OK;
}
