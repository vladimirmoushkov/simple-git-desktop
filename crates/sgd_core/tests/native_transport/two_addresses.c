/* A test rig for Linux (native_next_address.rs), loaded in front of the C library: gives `localhost` the two addresses that it
 * has on Windows and macOS, and another name two addresses of one kind. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <netdb.h>
#include <string.h>

int getaddrinfo(const char *name, const char *port, const struct addrinfo *hints, struct addrinfo **all) {
    int (*real)(const char *, const char *, const struct addrinfo *, struct addrinfo **) = dlsym(RTLD_NEXT, "getaddrinfo");
    int local = name && !strcmp(name, "localhost"), error;
    if ((!local && !(name && !strcmp(name, "two-of-one-kind.test"))) || (hints && hints->ai_flags & AI_NUMERICHOST))
        return real(name, port, hints, all);
    if ((error = real(local ? "::1" : "127.0.0.2", port, hints, all)))
        return error;
    while (*all) all = &(*all)->ai_next;
    return real("127.0.0.1", port, hints, all);
}
