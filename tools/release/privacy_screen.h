// Native privacy mode 1 renderer. Built by windows_components.py.
#pragma once
#include <windows.h>

namespace privacy {
struct Labels { LPCWSTR title, hint; };
inline Labels labels(LANGID lang) {
    switch (PRIMARYLANGID(lang)) {
    case LANG_CHINESE:
        switch (SUBLANGID(lang)) {
        case SUBLANG_CHINESE_TRADITIONAL:
        case SUBLANG_CHINESE_HONGKONG:
        case SUBLANG_CHINESE_MACAU: return {L"隱私模式", L"按 Ctrl + P 退出"};
        default: return {L"隐私模式", L"按 Ctrl + P 退出"};
        }
    case LANG_JAPANESE: return {L"プライバシーモード", L"Ctrl + P で終了"};
    case LANG_KOREAN: return {L"개인정보 보호 모드", L"Ctrl + P를 눌러 종료"};
    case LANG_FRENCH: return {L"Mode privé", L"Ctrl + P pour quitter"};
    case LANG_GERMAN: return {L"Privatsphäre", L"Mit Strg + P beenden"};
    case LANG_RUSSIAN: return {L"Режим приватности", L"Нажмите Ctrl + P для выхода"};
    case LANG_SPANISH: return {L"Modo de privacidad", L"Pulsa Ctrl + P para salir"};
    case LANG_PORTUGUESE: return {L"Modo de privacidade", L"Pressione Ctrl + P para sair"};
    default: return {L"Privacy mode", L"Press Ctrl + P to exit"};
    }
}

inline void paint(HDC dc, RECT bounds, UINT dpi, LANGID lang) {
    FillRect(dc, &bounds, static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH)));
    const auto text = labels(lang);
    const auto px = [dpi](int n) { return MulDiv(n, dpi, 96); };
    const int center = (bounds.bottom + bounds.top) / 2;
    const auto background = SetBkMode(dc, TRANSPARENT);
    const auto original = GetTextColor(dc);
    auto line = [&](LPCWSTR str, int y, int height, int size, int weight, int shade) {
        HFONT font = CreateFontW(-px(size), 0, 0, 0, weight, FALSE, FALSE, FALSE,
            DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
            DEFAULT_PITCH, PRIMARYLANGID(lang) == LANG_CHINESE ? L"Microsoft YaHei UI" : L"Segoe UI");
        auto old = font ? SelectObject(dc, font) : nullptr;
        RECT rc{bounds.left, center + px(y), bounds.right, center + px(y + height)};
        SetTextColor(dc, RGB(shade, shade, shade));
        DrawTextW(dc, str, -1, &rc, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX);
        if (old) SelectObject(dc, old);
        if (font) DeleteObject(font);
    };
    line(text.title, -34, 36, 24, FW_SEMIBOLD, 218);
    line(text.hint, 10, 24, 15, FW_NORMAL, 166);
    SetTextColor(dc, original);
    SetBkMode(dc, background);
}

inline void paintWindow(HWND hwnd, HDC dc) {
    RECT bounds{};
    GetClientRect(hwnd, &bounds);
    using WindowDpi = UINT(WINAPI *)(HWND);
    static const auto windowDpi = reinterpret_cast<WindowDpi>(
        GetProcAddress(GetModuleHandleW(L"user32.dll"), "GetDpiForWindow"));
    paint(dc, bounds, windowDpi ? windowDpi(hwnd) : GetDeviceCaps(dc, LOGPIXELSY),
          GetUserDefaultUILanguage());
}
}
