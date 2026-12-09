// Lightweight networking commands for linux/init.c (nolibc, no libc required),
// so Ethernet can be configured and tested directly from the initramfs shell on
// the Nexys A7 (even without an SD card) or in simulation.
#pragma once

// Self-contained Linux UAPI ABI definitions (avoids pulling host glibc headers
// under nolibc / -mabi=lp64).
#define RVH_AF_INET       2
#define RVH_AF_PACKET     17
#define RVH_SOCK_STREAM   1
#define RVH_SOCK_DGRAM    2
#define RVH_SOCK_RAW      3
#define RVH_IPPROTO_ICMP  1
#define RVH_ETH_P_IP      0x0800
#define RVH_IFNAMSIZ      16
#define RVH_IFF_UP        0x1
#define RVH_IFF_RUNNING   0x40
#define RVH_RTF_UP        0x0001
#define RVH_RTF_GATEWAY   0x0002

#define RVH_SIOCADDRT     0x890B
#define RVH_SIOCGIFFLAGS  0x8913
#define RVH_SIOCSIFFLAGS  0x8914
#define RVH_SIOCGIFADDR   0x8915
#define RVH_SIOCSIFADDR   0x8916
#define RVH_SIOCSIFNETMASK 0x891C
#define RVH_SIOCGIFHWADDR 0x8927
#define RVH_SIOCGIFINDEX  0x8933

struct rvh_sockaddr {
    unsigned short sa_family;
    char sa_data[14];
};
struct rvh_in_addr { unsigned int s_addr; };
struct rvh_sockaddr_in {
    unsigned short sin_family;
    unsigned short sin_port;
    struct rvh_in_addr sin_addr;
    unsigned char sin_zero[8];
};
struct rvh_sockaddr_ll {
    unsigned short sll_family;
    unsigned short sll_protocol;
    int            sll_ifindex;
    unsigned short sll_hatype;
    unsigned char  sll_pkttype;
    unsigned char  sll_halen;
    unsigned char  sll_addr[8];
};
struct rvh_ifreq {
    char ifr_name[RVH_IFNAMSIZ];
    union {
        struct rvh_sockaddr ifr_addr;
        struct rvh_sockaddr ifr_hwaddr;
        short               ifr_flags;
        int                 ifr_ifindex;
        unsigned char       pad[24];
    };
};
struct rvh_rtentry {
    unsigned long       rt_pad1;
    struct rvh_sockaddr rt_dst;
    struct rvh_sockaddr rt_gateway;
    struct rvh_sockaddr rt_genmask;
    unsigned short      rt_flags;
    short               rt_pad2;
    unsigned long       rt_pad3;
    void               *rt_pad4;
    short               rt_metric;
    char               *rt_dev;
    unsigned long       rt_mtu;
    unsigned long       rt_window;
    unsigned short      rt_irtt;
};

static inline unsigned short net_htons(unsigned short v) { return (v >> 8) | (v << 8); }
static inline unsigned int net_htonl(unsigned int v) {
    return ((v & 0xffu) << 24) | ((v & 0xff00u) << 8) | ((v >> 8) & 0xff00u) | (v >> 24);
}
static inline unsigned short net_ntohs(unsigned short v) { return net_htons(v); }
static inline unsigned int net_ntohl(unsigned int v) { return net_htonl(v); }

static int n_socket(int dom, int type, int proto) {
    return __sysret(my_syscall3(__NR_socket, dom, type, proto));
}
static int n_bind(int fd, const void *addr, unsigned int len) {
    return __sysret(my_syscall3(__NR_bind, fd, addr, len));
}
static int n_connect(int fd, const void *addr, unsigned int len) {
    return __sysret(my_syscall3(__NR_connect, fd, addr, len));
}
static ssize_t n_sendto(int fd, const void *buf, size_t len, int flags, const void *addr, unsigned int alen) {
    return __sysret(my_syscall6(__NR_sendto, fd, buf, len, flags, addr, alen));
}
static ssize_t n_recvfrom(int fd, void *buf, size_t len, int flags, void *addr, unsigned int *alen) {
    return __sysret(my_syscall6(__NR_recvfrom, fd, buf, len, flags, addr, alen));
}

static int parse_ipv4(const char *s, unsigned int *out_be) {
    unsigned int parts[4] = {0, 0, 0, 0};
    int idx = 0;
    const char *p = s;
    if (!*p) return -1;
    while (*p) {
        if (*p == '.') {
            if (++idx > 3) return -1;
            ++p;
            if (!*p || *p == '.') return -1;
            continue;
        }
        if (*p < '0' || *p > '9') return -1;
        parts[idx] = parts[idx] * 10 + (unsigned int)(*p - '0');
        if (parts[idx] > 255) return -1;
        ++p;
    }
    if (idx != 3) return -1;
    *out_be = net_htonl((parts[0] << 24) | (parts[1] << 16) | (parts[2] << 8) | parts[3]);
    return 0;
}

static char *append_uint(char *p, unsigned int v) {
    char tmp[12];
    int n = 0;
    do { tmp[n++] = (char)('0' + (v % 10)); v /= 10; } while (v);
    while (n > 0) *p++ = tmp[--n];
    return p;
}

static void fmt_ipv4(unsigned int ip_be, char *buf) {
    unsigned int h = net_ntohl(ip_be);
    char *p = buf;
    p = append_uint(p, (h >> 24) & 0xff); *p++ = '.';
    p = append_uint(p, (h >> 16) & 0xff); *p++ = '.';
    p = append_uint(p, (h >> 8) & 0xff);  *p++ = '.';
    p = append_uint(p, h & 0xff);         *p = '\0';
}

static unsigned short net_csum(const unsigned char *p, size_t len) {
    unsigned int sum = 0;
    for (size_t i = 0; i + 1 < len; i += 2) sum += ((unsigned int)p[i] << 8) | p[i + 1];
    if (len & 1) sum += (unsigned int)p[len - 1] << 8;
    while (sum >> 16) sum = (sum & 0xffff) + (sum >> 16);
    return (unsigned short)(~sum & 0xffff);
}

static int net_set_if(const char *ifname, unsigned int ip_be, unsigned int mask_be, int set_ip) {
    int fd = n_socket(RVH_AF_INET, RVH_SOCK_DGRAM, 0);
    if (fd < 0) return -1;
    struct rvh_ifreq ifr;
    memset(&ifr, 0, sizeof ifr);
    strncpy(ifr.ifr_name, ifname, RVH_IFNAMSIZ - 1);
    if (set_ip) {
        struct rvh_sockaddr_in *sin = (struct rvh_sockaddr_in *)&ifr.ifr_addr;
        sin->sin_family = RVH_AF_INET;
        sin->sin_addr.s_addr = ip_be;
        if (ioctl(fd, RVH_SIOCSIFADDR, &ifr) < 0) { close(fd); return -1; }
        sin->sin_addr.s_addr = mask_be;
        if (ioctl(fd, RVH_SIOCSIFNETMASK, &ifr) < 0) { close(fd); return -1; }
    }
    if (ioctl(fd, RVH_SIOCGIFFLAGS, &ifr) < 0) { close(fd); return -1; }
    ifr.ifr_flags |= RVH_IFF_UP | RVH_IFF_RUNNING;
    if (ioctl(fd, RVH_SIOCSIFFLAGS, &ifr) < 0) { close(fd); return -1; }
    close(fd);
    return 0;
}

static int net_add_default_gw(const char *ifname, unsigned int gw_be) {
    int fd = n_socket(RVH_AF_INET, RVH_SOCK_DGRAM, 0);
    if (fd < 0) return -1;
    struct rvh_rtentry rt;
    memset(&rt, 0, sizeof rt);
    ((struct rvh_sockaddr_in *)&rt.rt_dst)->sin_family = RVH_AF_INET;
    ((struct rvh_sockaddr_in *)&rt.rt_genmask)->sin_family = RVH_AF_INET;
    ((struct rvh_sockaddr_in *)&rt.rt_gateway)->sin_family = RVH_AF_INET;
    ((struct rvh_sockaddr_in *)&rt.rt_gateway)->sin_addr.s_addr = gw_be;
    rt.rt_flags = RVH_RTF_UP | RVH_RTF_GATEWAY;
    rt.rt_dev = (char *)ifname;
    int r = ioctl(fd, RVH_SIOCADDRT, &rt);
    close(fd);
    return r;
}

static void net_show_if(const char *ifname) {
    int fd = n_socket(RVH_AF_INET, RVH_SOCK_DGRAM, 0);
    if (fd < 0) { printf("ifconfig: socket error %d\n", errno); return; }
    struct rvh_ifreq ifr;
    memset(&ifr, 0, sizeof ifr);
    strncpy(ifr.ifr_name, ifname, RVH_IFNAMSIZ - 1);
    if (ioctl(fd, RVH_SIOCGIFFLAGS, &ifr) < 0) {
        printf("%s: not found\n", ifname);
        close(fd);
        return;
    }
    short flags = ifr.ifr_flags;
    unsigned char mac[6] = {0};
    if (ioctl(fd, RVH_SIOCGIFHWADDR, &ifr) == 0) memcpy(mac, ifr.ifr_hwaddr.sa_data, 6);
    char ipstr[16] = "none";
    if (ioctl(fd, RVH_SIOCGIFADDR, &ifr) == 0) {
        struct rvh_sockaddr_in *sin = (struct rvh_sockaddr_in *)&ifr.ifr_addr;
        fmt_ipv4(sin->sin_addr.s_addr, ipstr);
    }
    close(fd);
    printf("%s: %s mac=%02x:%02x:%02x:%02x:%02x:%02x ip=%s\n",
           ifname, (flags & RVH_IFF_UP) ? "UP" : "DOWN",
           mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], ipstr);
}

static void cmd_ifconfig(int argc, char **argv) {
    if (argc <= 1) {
        net_show_if("lo");
        net_show_if("eth0");
        return;
    }
    if (argc == 2) {
        net_show_if(argv[1]);
        return;
    }
    if (!strcmp(argv[2], "up")) {
        if (net_set_if(argv[1], 0, 0, 0) < 0) printf("ifconfig: error %d\n", errno);
        else net_show_if(argv[1]);
        return;
    }
    unsigned int ip = 0, mask = net_htonl(0xffffff00u);
    if (parse_ipv4(argv[2], &ip) < 0) { put("ifconfig: bad IPv4 address\n"); return; }
    if (argc >= 4 && parse_ipv4(argv[3], &mask) < 0) { put("ifconfig: bad netmask\n"); return; }
    if (net_set_if(argv[1], ip, mask, 1) < 0) printf("ifconfig: error %d\n", errno);
    else net_show_if(argv[1]);
}

// Build and send a raw Ethernet+IPv4+UDP+DHCP packet on ifindex.
static int dhcp_send(int pfd, int ifindex, const unsigned char mac[6], unsigned int xid,
                     unsigned char msg_type, unsigned int req_ip_be, unsigned int srv_ip_be) {
    unsigned char pkt[14 + 20 + 8 + 300];
    memset(pkt, 0, sizeof pkt);
    // Ethernet header
    memset(pkt, 0xff, 6);
    memcpy(pkt + 6, mac, 6);
    pkt[12] = 0x08; pkt[13] = 0x00;

    // DHCP payload
    unsigned char *d = pkt + 42;
    d[0] = 1; d[1] = 1; d[2] = 6;
    d[4] = (xid >> 24) & 0xff; d[5] = (xid >> 16) & 0xff;
    d[6] = (xid >> 8) & 0xff;  d[7] = xid & 0xff;
    d[10] = 0x80;  // broadcast flag
    memcpy(d + 28, mac, 6);
    d[236] = 99; d[237] = 130; d[238] = 83; d[239] = 99;
    size_t o = 240;
    d[o++] = 53; d[o++] = 1; d[o++] = msg_type;
    if (req_ip_be) {
        d[o++] = 50; d[o++] = 4; memcpy(d + o, &req_ip_be, 4); o += 4;
    }
    if (srv_ip_be) {
        d[o++] = 54; d[o++] = 4; memcpy(d + o, &srv_ip_be, 4); o += 4;
    }
    d[o++] = 55; d[o++] = 3; d[o++] = 1; d[o++] = 3; d[o++] = 6;  // mask, router, dns
    d[o++] = 255;

    // UDP header (checksum 0 is valid for IPv4 UDP)
    unsigned char *u = pkt + 34;
    unsigned short ulen = 8 + 300;
    u[0] = 0; u[1] = 68; u[2] = 0; u[3] = 67;
    u[4] = ulen >> 8; u[5] = ulen & 0xff;

    // IPv4 header
    unsigned char *ip = pkt + 14;
    unsigned short iplen = 20 + ulen;
    ip[0] = 0x45; ip[2] = iplen >> 8; ip[3] = iplen & 0xff;
    ip[8] = 64; ip[9] = 17;
    ip[16] = 255; ip[17] = 255; ip[18] = 255; ip[19] = 255;
    unsigned short c = net_csum(ip, 20);
    ip[10] = c >> 8; ip[11] = c & 0xff;

    struct rvh_sockaddr_ll sll;
    memset(&sll, 0, sizeof sll);
    sll.sll_family = RVH_AF_PACKET;
    sll.sll_ifindex = ifindex;
    sll.sll_halen = 6;
    memset(sll.sll_addr, 0xff, 6);
    return n_sendto(pfd, pkt, sizeof pkt, 0, &sll, sizeof sll) < 0 ? -1 : 0;
}

static int dhcp_recv(int pfd, unsigned int xid, unsigned char want_type,
                     unsigned int *yiaddr, unsigned int *mask, unsigned int *gw, unsigned int *srv) {
    unsigned char buf[1600];
    for (int tries = 0; tries < 20; ++tries) {
        struct pollfd pfd_s = { .fd = pfd, .events = POLLIN, .revents = 0 };
        if (poll(&pfd_s, 1, 250) <= 0) continue;
        ssize_t n = n_recvfrom(pfd, buf, sizeof buf, 0, NULL, NULL);
        if (n < 14 + 20 + 8 + 244) continue;
        if (buf[12] != 0x08 || buf[13] != 0x00) continue;
        unsigned char *ip = buf + 14;
        size_t ihl = (size_t)(ip[0] & 0x0f) * 4;
        if (ip[9] != 17 || 14 + ihl + 8 + 244 > (size_t)n) continue;
        unsigned char *u = ip + ihl;
        if (u[2] != 0 || u[3] != 68) continue;
        unsigned char *d = u + 8;
        size_t dlen = (size_t)n - (size_t)(d - buf);
        if (d[0] != 2) continue;
        unsigned int rxid = ((unsigned int)d[4] << 24) | ((unsigned int)d[5] << 16) |
                            ((unsigned int)d[6] << 8) | d[7];
        if (rxid != xid) continue;
        if (d[236] != 99 || d[237] != 130 || d[238] != 83 || d[239] != 99) continue;

        unsigned char mtype = 0;
        unsigned int m = net_htonl(0xffffff00u), r = 0, s = 0;
        for (size_t i = 240; i < dlen;) {
            unsigned char opt = d[i++];
            if (opt == 0) continue;
            if (opt == 255 || i >= dlen) break;
            unsigned char olen = d[i++];
            if (i + olen > dlen) break;
            if (opt == 53 && olen == 1) mtype = d[i];
            else if (opt == 1 && olen == 4) memcpy(&m, d + i, 4);
            else if (opt == 3 && olen >= 4) memcpy(&r, d + i, 4);
            else if (opt == 54 && olen == 4) memcpy(&s, d + i, 4);
            i += olen;
        }
        if (mtype != want_type) continue;
        memcpy(yiaddr, d + 16, 4);
        *mask = m;
        *gw = r;
        *srv = s ? s : *(unsigned int *)(ip + 12);
        return 0;
    }
    return -1;
}

static void cmd_dhcp(const char *ifname) {
    if (net_set_if(ifname, 0, 0, 0) < 0) {
        printf("dhcp: cannot bring up %s (error %d)\n", ifname, errno);
        return;
    }
    int ctl = n_socket(RVH_AF_INET, RVH_SOCK_DGRAM, 0);
    if (ctl < 0) { printf("dhcp: socket error %d\n", errno); return; }
    struct rvh_ifreq ifr;
    memset(&ifr, 0, sizeof ifr);
    strncpy(ifr.ifr_name, ifname, RVH_IFNAMSIZ - 1);
    if (ioctl(ctl, RVH_SIOCGIFINDEX, &ifr) < 0) { close(ctl); printf("dhcp: no %s\n", ifname); return; }
    int ifindex = ifr.ifr_ifindex;
    unsigned char mac[6] = {0};
    ioctl(ctl, RVH_SIOCGIFHWADDR, &ifr);
    memcpy(mac, ifr.ifr_hwaddr.sa_data, 6);
    close(ctl);

    int pfd = n_socket(RVH_AF_PACKET, RVH_SOCK_RAW, net_htons(RVH_ETH_P_IP));
    if (pfd < 0) { printf("dhcp: packet socket error %d\n", errno); return; }
    struct rvh_sockaddr_ll sll;
    memset(&sll, 0, sizeof sll);
    sll.sll_family = RVH_AF_PACKET;
    sll.sll_protocol = net_htons(RVH_ETH_P_IP);
    sll.sll_ifindex = ifindex;
    n_bind(pfd, &sll, sizeof sll);

    unsigned int xid = 0x52564801u ^ (unsigned int)getpid();
    unsigned int yi = 0, mask = 0, gw = 0, srv = 0;
    printf("dhcp: discovering on %s...\n", ifname);
    if (dhcp_send(pfd, ifindex, mac, xid, 1, 0, 0) < 0 ||
        dhcp_recv(pfd, xid, 2, &yi, &mask, &gw, &srv) < 0) {
        close(pfd);
        put("dhcp: timed out waiting for offer\n");
        return;
    }
    if (dhcp_send(pfd, ifindex, mac, xid, 3, yi, srv) < 0 ||
        dhcp_recv(pfd, xid, 5, &yi, &mask, &gw, &srv) < 0) {
        close(pfd);
        put("dhcp: timed out waiting for ack\n");
        return;
    }
    close(pfd);

    net_set_if(ifname, yi, mask, 1);
    if (gw) net_add_default_gw(ifname, gw);
    char ips[16], ms[16], gws[16];
    fmt_ipv4(yi, ips); fmt_ipv4(mask, ms); fmt_ipv4(gw, gws);
    printf("dhcp: leased %s mask %s gw %s\n", ips, ms, gws);
}

static void cmd_ping(const char *ipstr, int count) {
    unsigned int dst_be = 0;
    if (parse_ipv4(ipstr, &dst_be) < 0) { put("ping: bad IPv4 address\n"); return; }
    int fd = n_socket(RVH_AF_INET, RVH_SOCK_RAW, RVH_IPPROTO_ICMP);
    if (fd < 0) { printf("ping: socket error %d\n", errno); return; }

    struct rvh_sockaddr_in dst;
    memset(&dst, 0, sizeof dst);
    dst.sin_family = RVH_AF_INET;
    dst.sin_addr.s_addr = dst_be;

    unsigned short id = (unsigned short)(getpid() & 0xffff);
    int rx_ok = 0;
    printf("PING %s: 56 data bytes\n", ipstr);
    for (int seq = 1; seq <= count; ++seq) {
        unsigned char req[64];
        memset(req, 0, sizeof req);
        req[0] = 8;  // ICMP Echo Request
        req[4] = id >> 8; req[5] = id & 0xff;
        req[6] = (seq >> 8) & 0xff; req[7] = seq & 0xff;
        for (int i = 8; i < 64; ++i) req[i] = (unsigned char)i;
        unsigned short c = net_csum(req, sizeof req);
        req[2] = c >> 8; req[3] = c & 0xff;

        if (n_sendto(fd, req, sizeof req, 0, &dst, sizeof dst) < 0) {
            printf("ping: send error %d\n", errno);
            break;
        }
        int got = 0;
        for (int tries = 0; tries < 10 && !got; ++tries) {
            struct pollfd pfd_s = { .fd = fd, .events = POLLIN, .revents = 0 };
            if (poll(&pfd_s, 1, 200) <= 0) continue;
            unsigned char rep[256];
            ssize_t n = n_recvfrom(fd, rep, sizeof rep, 0, NULL, NULL);
            if (n < 28) continue;
            size_t ihl = (size_t)(rep[0] & 0x0f) * 4;
            if (ihl + 8 > (size_t)n) continue;
            unsigned char *ic = rep + ihl;
            unsigned short rid = ((unsigned short)ic[4] << 8) | ic[5];
            unsigned short rseq = ((unsigned short)ic[6] << 8) | ic[7];
            if (ic[0] == 0 && rid == id && rseq == seq) {
                char from[16];
                unsigned int src_be = 0;
                memcpy(&src_be, rep + 12, 4);
                fmt_ipv4(src_be, from);
                printf("%d bytes from %s: icmp_seq=%d ttl=%u\n", (int)(n - ihl), from, rseq, rep[8]);
                ++rx_ok;
                got = 1;
            }
        }
        if (!got) printf("Request timeout for icmp_seq %d\n", seq);
    }
    close(fd);
    printf("--- %s ping statistics ---\n%d transmitted, %d received\n", ipstr, count, rx_ok);
}

static void cmd_httpget(const char *ipstr, int port, const char *path) {
    unsigned int dst_be = 0;
    if (parse_ipv4(ipstr, &dst_be) < 0) { put("httpget: bad IPv4 address\n"); return; }
    int fd = n_socket(RVH_AF_INET, RVH_SOCK_STREAM, 0);
    if (fd < 0) { printf("httpget: socket error %d\n", errno); return; }

    struct rvh_sockaddr_in dst;
    memset(&dst, 0, sizeof dst);
    dst.sin_family = RVH_AF_INET;
    dst.sin_port = net_htons((unsigned short)port);
    dst.sin_addr.s_addr = dst_be;
    if (n_connect(fd, &dst, sizeof dst) < 0) {
        printf("httpget: connect error %d\n", errno);
        close(fd);
        return;
    }
    const char *hdr1 = "GET ";
    const char *hdr2 = " HTTP/1.0\r\nHost: ";
    const char *hdr3 = "\r\nConnection: close\r\n\r\n";
    write(fd, hdr1, strlen(hdr1));
    write(fd, path, strlen(path));
    write(fd, hdr2, strlen(hdr2));
    write(fd, ipstr, strlen(ipstr));
    write(fd, hdr3, strlen(hdr3));
    char buf[512];
    ssize_t n;
    while ((n = read(fd, buf, sizeof buf)) > 0) write(1, buf, (size_t)n);
    close(fd);
}
