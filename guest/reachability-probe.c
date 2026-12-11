// Asks the original iOS 6 SystemConfiguration whether the internet is reachable, as apps that
// check before they connect do. Pass "online" or "offline" for the answer expected. Offline it
// also looks up a name and connects to an address on the internet, which must both fail.
typedef unsigned int u32;
typedef unsigned char u8;

struct sockaddr_in {
    u8 sin_len;
    u8 sin_family;
    unsigned short sin_port;
    u32 sin_addr;
    char sin_zero[8];
};

extern void *SCNetworkReachabilityCreateWithAddress(void *allocator, const struct sockaddr_in *address);
extern u8 SCNetworkReachabilityGetFlags(void *target, u32 *flags);
extern int printf(const char *format, ...);
extern int strcmp(const char *left, const char *right);
extern int getaddrinfo(const char *name, const char *service, const void *hints, void **results);
extern int socket(int domain, int type, int protocol);
extern int connect(int descriptor, const struct sockaddr_in *address, u32 size);
extern int close(int descriptor);

enum { REACHABLE = 1u << 1, IS_WWAN = 1u << 18 };

static int check(const char *name, u32 address, int online) {
    struct sockaddr_in target = { sizeof target, 2, 0, address, { 0 } };
    void *reachability = SCNetworkReachabilityCreateWithAddress(0, &target);
    u32 flags = 0;
    if (!reachability) {
        printf("FAIL: no reachability target for %s\n", name);
        return 1;
    }
    u8 known = SCNetworkReachabilityGetFlags(reachability, &flags);
    printf("%s: known=%d flags=%#x\n", name, known, flags);
    int reachable = known && (flags & REACHABLE) && !(flags & IS_WWAN);
    if (online != reachable) {
        printf("FAIL: %s should be %s\n", name, online ? "reachable through Wi-Fi" : "unreachable");
        return 1;
    }
    return 0;
}

int main(int argc, char **argv) {
    int online = argc > 1 && !strcmp(argv[1], "online");
    // 0.0.0.0 is how Apple's Reachability sample asks about the internet as a whole.
    if (check("the internet", 0, online) || check("8.8.8.8", 0x08080808, online))
        return 1;
    if (!online) {
        void *results = 0;
        if (!getaddrinfo("example.com", 0, 0, &results)) {
            printf("FAIL: example.com was found offline\n");
            return 1;
        }
        // 192.0.2.1, a documentation address, in network byte order.
        struct sockaddr_in remote = { sizeof remote, 2, 0x5000, 0x010200c0, { 0 } };
        int descriptor = socket(2, 1, 0);
        if (descriptor < 0 || !connect(descriptor, &remote, sizeof remote)) {
            printf("FAIL: a connection to the internet opened offline\n");
            return 1;
        }
        close(descriptor);
    }
    printf("PASS: SCNetworkReachability reports the internet %s\n",
           online ? "reachable through Wi-Fi" : "unreachable");
    return 0;
}
