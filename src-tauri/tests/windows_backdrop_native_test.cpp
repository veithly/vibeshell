// Standalone, non-interactive regression tests for the Windows-only shim.
// No production database, desktop material, or other window is modified.
#include "../src/platform/windows_backdrop.cpp"
#include <cstdio>

int main() {
    int failures = 0;
    auto check = [&](bool ok, const char* name) {
        std::printf("%s %s\n", ok ? "PASS" : "FAIL", name);
        if (!ok) ++failures;
    };
    WindowList first, second;
    check(first.equals(second), "empty exclusion lists compare equally");
    bool allocated = true;
    for (SIZE_T i = 1; i <= 130; ++i) {
        allocated = first.push(reinterpret_cast<HWND>(i)) && allocated;
        allocated = second.push(reinterpret_cast<HWND>(i)) && allocated;
    }
    check(allocated && first.count == 130 && first.equals(second), "growth preserves HWND order and length");
    second.data[10] = reinterpret_cast<HWND>(9999);
    check(!first.equals(second), "z-order differences invalidate the scene cache");
    first.clear();
    const auto* retained = first.data;
    check(first.push(reinterpret_cast<HWND>(7)) && first.data == retained, "timer iterations reuse allocated storage");
    first.swap(second);
    check(first.count == 130 && second.count == 1 && second.data[0] == reinterpret_cast<HWND>(7), "ownership swap preserves both buffers");
    WindowList bounded;
    allocated = true;
    for (SIZE_T i = 0; i < 65536; ++i) allocated = bounded.push(reinterpret_cast<HWND>(i)) && allocated;
    check(allocated && !bounded.push(nullptr) && bounded.count == 65536, "enumeration limit fails safely without overflow");
    check(vibeshell_attach_live_backdrop(nullptr) == E_INVALIDARG, "invalid host fails before changing any desktop state");
    return failures ? 1 : 0;
}
