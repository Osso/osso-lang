#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    unsigned char *start;
    size_t length;
    size_t capacity;
} Buffer;

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--help") == 0) {
        puts("Usage: host LIBRARY");
        return 0;
    }
    if (argc != 2 || argv[1][0] == '-') {
        fputs("Usage: host LIBRARY\n", stderr);
        return 1;
    }
    if (dlsym(RTLD_DEFAULT, "_Unwind_Resume") != NULL) {
        fputs("The unwinder is already visible globally\n", stderr);
        return 1;
    }
    void *library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        fprintf(stderr, "dlopen: %s\n", dlerror());
        return 1;
    }
    Buffer (*interface)(void) =
        (Buffer (*)(void))dlsym(library, "osso_interface");
    void (*release)(Buffer) = (void (*)(Buffer))dlsym(library, "osso_free");
    if (!interface || !release) {
        fputs("Missing osso_interface or osso_free\n", stderr);
        return 1;
    }
    Buffer response = interface();
    const size_t header_size = 1 + sizeof(uint64_t);
    const int success = response.length > header_size && response.start[0] == 0;
    if (!success) {
        fputs("osso_interface failed: ", stderr);
        if (response.length > header_size)
            fwrite(response.start + header_size, 1,
                   response.length - header_size, stderr);
        fputc('\n', stderr);
    }
    release(response);
    return success ? 0 : 1;
}
