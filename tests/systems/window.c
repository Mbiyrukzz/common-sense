// Starts an app for Windows like somebody who clicks on it: without a console, and nobody gets what it prints. If the app opens a window
// because of an error, this prints what is in there and closes it. Without an argument for the app, this prints what Windows shows of
// the file instead.
#include <stdbool.h>
#include <stdio.h>
#include <windows.h>

static void say(const wchar_t *text) {
    char bytes[8000];
    WideCharToMultiByte(CP_UTF8, 0, text, -1, bytes, sizeof bytes, 0, 0);
    printf("%s\n", bytes);
}

static int show(const wchar_t *file) {
    static char about[8000];
    const wchar_t *names[] = {L"\\StringFileInfo\\000004b0\\FileDescription", L"\\StringFileInfo\\000004b0\\ProductVersion"};
    if (!GetFileVersionInfoW(file, 0, sizeof about, about)) return 1;
    for (int i = 0; i < 2; i++) {
        wchar_t *text;
        UINT size;
        if (!VerQueryValueW(about, names[i], (void **)&text, &size)) return 1;
        say(text);
    }
    // Every size that is in the file, and the colour of a dot near its middle.
    int widths[] = {16, 20, 24, 32, 40, 48, 64, 256};
    for (int i = 0; i < 8; i++) {
        int width = widths[i];
        HICON icon = 0;
        if (PrivateExtractIconsW(file, 0, width, width, &icon, 0, 1, 0) != 1 || !icon) return 1;
        HDC picture = CreateCompatibleDC(0);
        BITMAPINFO info = {{sizeof info.bmiHeader, width, width, 1, 32}};
        void *dots;
        SelectObject(picture, CreateDIBSection(picture, &info, DIB_RGB_COLORS, &dots, 0, 0));
        DrawIconEx(picture, 0, 0, icon, width, width, 0, 0, DI_NORMAL);
        COLORREF color = GetPixel(picture, width * 5 / 8, width * 5 / 8);
        printf("%d: %d, %d, %d\n", width, GetRValue(color), GetGValue(color), GetBValue(color));
    }
    return 0;
}

// Prints what is in the window for an error, if that is there and has its text already, and presses its button.
static bool close_window_of(DWORD app) {
    for (HWND window = 0; (window = FindWindowExW(0, window, L"#32770", 0));) {
        DWORD owner;
        wchar_t title[200], text[4000] = L"";
        GetWindowThreadProcessId(window, &owner);
        if (owner != app) continue;
        HWND label = GetDlgItem(window, 0xffff);
        if (!label || !SendMessageW(label, WM_GETTEXT, 4000, (LPARAM)text)) return false;
        GetWindowTextW(window, title, 200);
        printf("a window opens: ");
        say(title);
        say(text);
        PostMessageW(window, WM_COMMAND, IDOK, 0);
        return true;
    }
    return false;
}

int main(int count, char **args) {
    wchar_t file[MAX_PATH];
    if (count < 2 || !MultiByteToWideChar(CP_UTF8, 0, args[1], -1, file, MAX_PATH)) return 1;
    if (count == 2) return show(file);
    char line[1000];
    snprintf(line, sizeof line, "\"%s\" %s", args[1], args[2]);
    // Otherwise, the app would print into this one.
    FreeConsole();
    STARTUPINFOA start = {.cb = sizeof start};
    PROCESS_INFORMATION app;
    if (!CreateProcessA(0, line, 0, 0, FALSE, 0, 0, 0, &start, &app)) return 1;
    bool is_closed = false;
    for (int i = 0; i < 600 && WaitForSingleObject(app.hProcess, 50); i++) {
        if (!is_closed) is_closed = close_window_of(app.dwProcessId);
    }
    DWORD code;
    GetExitCodeProcess(app.hProcess, &code);
    if (code == STILL_ACTIVE) {
        printf("the app goes on\n");
        TerminateProcess(app.hProcess, 1);
        return 1;
    }
    printf("the app has ended with %lu\n", code);
    return 0;
}
