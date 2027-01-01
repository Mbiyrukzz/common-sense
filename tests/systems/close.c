// Starts a program for Windows, closes its console as soon as it has said something, and says how it has ended. Windows gives a program some
// seconds for that. There is nobody here who could close a console, so this does what Windows does then: it calls a function in a new
// thread of the program.
#include <stdio.h>
#include <windows.h>

int main(int count, char **args) {
    SECURITY_ATTRIBUTES for_both = {sizeof for_both, 0, TRUE};
    HANDLE here, there;
    if (count != 2 || !CreatePipe(&here, &there, &for_both, 0)) return 1;
    STARTUPINFOA start = {.cb = sizeof start, .dwFlags = STARTF_USESTDHANDLES, .hStdError = there};
    start.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
    PROCESS_INFORMATION program;
    if (!CreateProcessA(0, args[1], 0, 0, TRUE, 0, 0, 0, &start, &program)) return 1;
    CloseHandle(there);

    char said;
    DWORD size, code;
    if (!ReadFile(here, &said, 1, &size, 0)) return 1;
    void *close = (void *)GetProcAddress(GetModuleHandleA("kernelbase.dll"), "CtrlRoutine");
    if (!CreateRemoteThread(program.hProcess, 0, 0, close, (void *)(size_t)CTRL_CLOSE_EVENT, 0, 0)) return 1;
    if (WaitForSingleObject(program.hProcess, 10000)) {
        printf("the program goes on\n");
        TerminateProcess(program.hProcess, 1);
        return 1;
    }
    GetExitCodeProcess(program.hProcess, &code);
    printf("the program has ended with %lu\n", code);
    return 0;
}
