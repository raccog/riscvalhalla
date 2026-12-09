#include "net_backend.h"

#include <algorithm>
#include <cstring>
#include <stdexcept>

#ifdef __linux__
#include <cerrno>
#include <fcntl.h>
#include <linux/if.h>
#include <linux/if_tun.h>
#include <sys/ioctl.h>
#include <unistd.h>
#endif

namespace {

constexpr std::array<uint8_t, 6> GW_MAC  = {0x52, 0x54, 0x00, 0x12, 0x35, 0x02};
constexpr std::array<uint8_t, 4> GW_IP   = {10, 0, 2, 2};
constexpr std::array<uint8_t, 4> GUEST_IP = {10, 0, 2, 15};
constexpr std::array<uint8_t, 4> NETMASK = {255, 255, 255, 0};

uint16_t rd16be(const uint8_t *p) { return uint16_t((uint16_t(p[0]) << 8) | p[1]); }
uint32_t rd32be(const uint8_t *p) {
    return (uint32_t(p[0]) << 24) | (uint32_t(p[1]) << 16) | (uint32_t(p[2]) << 8) | p[3];
}
void wr16be(uint8_t *p, uint16_t v) {
    p[0] = uint8_t(v >> 8);
    p[1] = uint8_t(v & 0xff);
}
void wr32be(uint8_t *p, uint32_t v) {
    p[0] = uint8_t(v >> 24);
    p[1] = uint8_t((v >> 16) & 0xff);
    p[2] = uint8_t((v >> 8) & 0xff);
    p[3] = uint8_t(v & 0xff);
}

uint32_t checksumAdd(uint32_t sum, const uint8_t *data, size_t len) {
    for (size_t i = 0; i + 1 < len; i += 2) sum += rd16be(data + i);
    if (len & 1) sum += uint32_t(data[len - 1]) << 8;
    return sum;
}

uint16_t checksumFold(uint32_t sum) {
    while (sum >> 16) sum = (sum & 0xffff) + (sum >> 16);
    return uint16_t(~sum & 0xffff);
}

uint16_t ipChecksum(const uint8_t *hdr, size_t len) {
    return checksumFold(checksumAdd(0, hdr, len));
}

uint16_t transportChecksum(const uint8_t *srcIp, const uint8_t *dstIp, uint8_t proto,
                           const uint8_t *payload, size_t len) {
    uint32_t sum = 0;
    sum = checksumAdd(sum, srcIp, 4);
    sum = checksumAdd(sum, dstIp, 4);
    sum += proto;
    sum += uint32_t(len);
    sum = checksumAdd(sum, payload, len);
    return checksumFold(sum);
}

// Built-in virtual Ethernet gateway (10.0.2.2) requiring no host privileges:
// serves ARP, DHCP (assigning 10.0.2.15/24), ICMP echo (ping), and a small
// HTTP/1.0 server on TCP port 80 so guests can test the full IPv4/UDP/TCP
// stack offline or inside a sandbox.
class UserNetBackend final : public NetBackend {
public:
    void sendFrame(const std::vector<uint8_t> &frame) override {
        if (frame.size() < 14) return;
        const uint16_t ethType = rd16be(frame.data() + 12);
        if (ethType == 0x0806) {
            handleArp(frame);
        } else if (ethType == 0x0800) {
            handleIpv4(frame);
        }
    }

    bool recvFrame(std::vector<uint8_t> &out) override {
        if (rxQueue.empty()) return false;
        out = std::move(rxQueue.front());
        rxQueue.pop_front();
        return true;
    }

    bool hasRx() override { return !rxQueue.empty(); }

private:
    std::deque<std::vector<uint8_t>> rxQueue;
    uint16_t ipId = 1;
    uint32_t tcpSeq = 0x10000000;

    void enqueueEth(const uint8_t *dstMac, uint16_t ethType, const uint8_t *payload, size_t len) {
        std::vector<uint8_t> f(14 + len);
        std::memcpy(f.data(), dstMac, 6);
        std::memcpy(f.data() + 6, GW_MAC.data(), 6);
        wr16be(f.data() + 12, ethType);
        std::memcpy(f.data() + 14, payload, len);
        if (f.size() < 60) f.resize(60, 0);
        rxQueue.push_back(std::move(f));
    }

    void enqueueIpv4(const uint8_t *dstMac, const uint8_t *dstIp, uint8_t proto,
                     const uint8_t *payload, size_t len) {
        std::vector<uint8_t> pkt(20 + len, 0);
        pkt[0] = 0x45;
        wr16be(pkt.data() + 2, uint16_t(pkt.size()));
        wr16be(pkt.data() + 4, ipId++);
        pkt[6] = 0x40;  // DF
        pkt[8] = 64;    // TTL
        pkt[9] = proto;
        std::memcpy(pkt.data() + 12, GW_IP.data(), 4);
        std::memcpy(pkt.data() + 16, dstIp, 4);
        wr16be(pkt.data() + 10, ipChecksum(pkt.data(), 20));
        std::memcpy(pkt.data() + 20, payload, len);
        enqueueEth(dstMac, 0x0800, pkt.data(), pkt.size());
    }

    void handleArp(const std::vector<uint8_t> &frame) {
        if (frame.size() < 14 + 28) return;
        const uint8_t *arp = frame.data() + 14;
        if (rd16be(arp) != 1 || rd16be(arp + 2) != 0x0800 || arp[4] != 6 || arp[5] != 4) return;
        if (rd16be(arp + 6) != 1) return;  // only ARP request
        if (std::memcmp(arp + 24, GW_IP.data(), 4) != 0) return;

        uint8_t reply[28];
        wr16be(reply + 0, 1);
        wr16be(reply + 2, 0x0800);
        reply[4] = 6;
        reply[5] = 4;
        wr16be(reply + 6, 2);  // ARP reply
        std::memcpy(reply + 8, GW_MAC.data(), 6);
        std::memcpy(reply + 14, GW_IP.data(), 4);
        std::memcpy(reply + 18, arp + 8, 6);
        std::memcpy(reply + 24, arp + 14, 4);
        enqueueEth(arp + 8, 0x0806, reply, sizeof(reply));
    }

    void handleIpv4(const std::vector<uint8_t> &frame) {
        if (frame.size() < 14 + 20) return;
        const uint8_t *srcMac = frame.data() + 6;
        const uint8_t *ip = frame.data() + 14;
        if ((ip[0] >> 4) != 4) return;
        const size_t ihl = size_t(ip[0] & 0x0f) * 4;
        const size_t totalLen = rd16be(ip + 2);
        if (ihl < 20 || totalLen < ihl || 14 + totalLen > frame.size()) return;

        const uint8_t proto = ip[9];
        const uint8_t *srcIp = ip + 12;
        const uint8_t *dstIp = ip + 16;
        const uint8_t *l4 = ip + ihl;
        const size_t l4Len = totalLen - ihl;

        const bool forGw = std::memcmp(dstIp, GW_IP.data(), 4) == 0;
        const bool isBcast = dstIp[0] == 255 && dstIp[1] == 255 && dstIp[2] == 255 && dstIp[3] == 255;

        if (proto == 1 && forGw) {
            handleIcmp(srcMac, srcIp, l4, l4Len);
        } else if (proto == 17 && (forGw || isBcast)) {
            handleUdp(srcMac, l4, l4Len);
        } else if (proto == 6 && forGw) {
            handleTcp(srcMac, srcIp, l4, l4Len);
        }
    }

    void handleIcmp(const uint8_t *srcMac, const uint8_t *srcIp, const uint8_t *icmp, size_t len) {
        if (len < 8 || icmp[0] != 8 || icmp[1] != 0) return;  // Echo Request
        std::vector<uint8_t> reply(icmp, icmp + len);
        reply[0] = 0;  // Echo Reply
        reply[2] = 0;
        reply[3] = 0;
        wr16be(reply.data() + 2, ipChecksum(reply.data(), reply.size()));
        enqueueIpv4(srcMac, srcIp, 1, reply.data(), reply.size());
    }

    void handleUdp(const uint8_t *srcMac, const uint8_t *udp, size_t len) {
        if (len < 8) return;
        const uint16_t srcPort = rd16be(udp);
        const uint16_t dstPort = rd16be(udp + 2);
        const size_t udpLen = rd16be(udp + 4);
        if (udpLen < 8 || udpLen > len) return;
        if (srcPort == 68 && dstPort == 67) handleDhcp(srcMac, udp + 8, udpLen - 8);
    }

    void handleDhcp(const uint8_t *srcMac, const uint8_t *dhcp, size_t len) {
        if (len < 240 || dhcp[0] != 1) return;  // BOOTREQUEST
        if (dhcp[236] != 99 || dhcp[237] != 130 || dhcp[238] != 83 || dhcp[239] != 99) return;

        uint8_t msgType = 0;
        for (size_t i = 240; i < len;) {
            const uint8_t opt = dhcp[i++];
            if (opt == 0) continue;
            if (opt == 255) break;
            if (i >= len) break;
            const uint8_t olen = dhcp[i++];
            if (i + olen > len) break;
            if (opt == 53 && olen == 1) msgType = dhcp[i];
            i += olen;
        }
        uint8_t replyType = 0;
        if (msgType == 1) replyType = 2;       // DISCOVER -> OFFER
        else if (msgType == 3) replyType = 5;  // REQUEST  -> ACK
        else return;

        std::vector<uint8_t> bootp(240, 0);
        bootp[0] = 2;  // BOOTREPLY
        bootp[1] = 1;  // Ethernet
        bootp[2] = 6;
        std::memcpy(bootp.data() + 4, dhcp + 4, 4);    // xid
        std::memcpy(bootp.data() + 10, dhcp + 10, 2);  // flags
        std::memcpy(bootp.data() + 16, GUEST_IP.data(), 4);  // yiaddr
        std::memcpy(bootp.data() + 20, GW_IP.data(), 4);     // siaddr
        std::memcpy(bootp.data() + 28, dhcp + 28, 16);       // chaddr
        bootp[236] = 99; bootp[237] = 130; bootp[238] = 83; bootp[239] = 99;

        auto addOpt = [&](uint8_t code, std::initializer_list<uint8_t> vals) {
            bootp.push_back(code);
            bootp.push_back(uint8_t(vals.size()));
            for (uint8_t v : vals) bootp.push_back(v);
        };
        addOpt(53, {replyType});
        addOpt(54, {GW_IP[0], GW_IP[1], GW_IP[2], GW_IP[3]});
        addOpt(51, {0x00, 0x01, 0x51, 0x80});  // 86400s lease
        addOpt(1, {NETMASK[0], NETMASK[1], NETMASK[2], NETMASK[3]});
        addOpt(3, {GW_IP[0], GW_IP[1], GW_IP[2], GW_IP[3]});
        addOpt(6, {GW_IP[0], GW_IP[1], GW_IP[2], GW_IP[3]});
        bootp.push_back(255);
        while (bootp.size() < 300) bootp.push_back(0);

        const uint8_t bcastIp[4] = {255, 255, 255, 255};
        const uint8_t bcastMac[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
        const bool bcast = (rd16be(dhcp + 10) & 0x8000) != 0;
        const uint8_t *dstIp = bcast ? bcastIp : GUEST_IP.data();
        const uint8_t *dstMac = bcast ? bcastMac : srcMac;

        std::vector<uint8_t> udp(8 + bootp.size(), 0);
        wr16be(udp.data() + 0, 67);
        wr16be(udp.data() + 2, 68);
        wr16be(udp.data() + 4, uint16_t(udp.size()));
        std::memcpy(udp.data() + 8, bootp.data(), bootp.size());
        uint16_t csum = transportChecksum(GW_IP.data(), dstIp, 17, udp.data(), udp.size());
        wr16be(udp.data() + 6, csum == 0 ? 0xffff : csum);

        enqueueIpv4(dstMac, dstIp, 17, udp.data(), udp.size());
    }

    void sendTcp(const uint8_t *dstMac, const uint8_t *dstIp, uint16_t srcPort, uint16_t dstPort,
                 uint32_t seq, uint32_t ack, uint8_t flags, const uint8_t *data, size_t len) {
        std::vector<uint8_t> seg(20 + len, 0);
        wr16be(seg.data() + 0, srcPort);
        wr16be(seg.data() + 2, dstPort);
        wr32be(seg.data() + 4, seq);
        wr32be(seg.data() + 8, ack);
        seg[12] = 0x50;  // data offset = 20 bytes
        seg[13] = flags;
        wr16be(seg.data() + 14, 16384);  // window
        if (len) std::memcpy(seg.data() + 20, data, len);
        wr16be(seg.data() + 16, transportChecksum(GW_IP.data(), dstIp, 6, seg.data(), seg.size()));
        enqueueIpv4(dstMac, dstIp, 6, seg.data(), seg.size());
    }

    void handleTcp(const uint8_t *srcMac, const uint8_t *srcIp, const uint8_t *tcp, size_t len) {
        if (len < 20) return;
        const uint16_t srcPort = rd16be(tcp);
        const uint16_t dstPort = rd16be(tcp + 2);
        const uint32_t seq = rd32be(tcp + 4);
        const uint32_t ack = rd32be(tcp + 8);
        const size_t dataOff = size_t(tcp[12] >> 4) * 4;
        const uint8_t flags = tcp[13];
        if (dataOff < 20 || dataOff > len) return;
        const size_t payloadLen = len - dataOff;

        constexpr uint8_t FIN = 0x01, SYN = 0x02, RST = 0x04, PSH = 0x08, ACK = 0x10;
        if (flags & RST) return;

        if (dstPort != 80) {
            if (flags & SYN)
                sendTcp(srcMac, srcIp, dstPort, srcPort, 0, seq + 1, RST | ACK, nullptr, 0);
            return;
        }
        if ((flags & SYN) && !(flags & ACK)) {
            const uint32_t isn = tcpSeq;
            tcpSeq += 0x10000;
            sendTcp(srcMac, srcIp, 80, srcPort, isn, seq + 1, SYN | ACK, nullptr, 0);
        } else if (payloadLen > 0) {
            static const char kHttpReply[] =
                "HTTP/1.0 200 OK\r\n"
                "Content-Type: text/plain\r\n"
                "Connection: close\r\n"
                "\r\n"
                "Hello from riscvalhalla virtual gateway (10.0.2.2)!\n";
            const size_t rlen = sizeof(kHttpReply) - 1;
            sendTcp(srcMac, srcIp, 80, srcPort, ack, seq + uint32_t(payloadLen), PSH | ACK | FIN,
                    reinterpret_cast<const uint8_t *>(kHttpReply), rlen);
        } else if (flags & FIN) {
            sendTcp(srcMac, srcIp, 80, srcPort, ack, seq + 1, ACK, nullptr, 0);
        }
    }
};

#ifdef __linux__
class TapNetBackend final : public NetBackend {
public:
    explicit TapNetBackend(const std::string &ifname) {
        fd = ::open("/dev/net/tun", O_RDWR | O_NONBLOCK);
        if (fd < 0)
            throw std::runtime_error("could not open /dev/net/tun: " + std::string(std::strerror(errno)));
        struct ifreq ifr {};
        ifr.ifr_flags = IFF_TAP | IFF_NO_PI;
        if (!ifname.empty()) {
            std::strncpy(ifr.ifr_name, ifname.c_str(), IFNAMSIZ - 1);
            ifr.ifr_name[IFNAMSIZ - 1] = '\0';
        }
        if (::ioctl(fd, TUNSETIFF, &ifr) < 0) {
            const int err = errno;
            ::close(fd);
            fd = -1;
            throw std::runtime_error("TUNSETIFF(" + ifname + ") failed: " + std::strerror(err));
        }
    }

    ~TapNetBackend() override {
        if (fd >= 0) ::close(fd);
    }

    void sendFrame(const std::vector<uint8_t> &frame) override {
        if (fd < 0 || frame.empty()) return;
        const ssize_t ignored = ::write(fd, frame.data(), frame.size());
        (void)ignored;
    }

    bool recvFrame(std::vector<uint8_t> &out) override {
        pollTap();
        if (rxQueue.empty()) return false;
        out = std::move(rxQueue.front());
        rxQueue.pop_front();
        return true;
    }

    bool hasRx() override {
        pollTap();
        return !rxQueue.empty();
    }

private:
    int fd = -1;
    std::deque<std::vector<uint8_t>> rxQueue;

    void pollTap() {
        if (fd < 0 || rxQueue.size() >= 32) return;
        uint8_t buf[2048];
        for (int i = 0; i < 4 && rxQueue.size() < 32; ++i) {
            const ssize_t n = ::read(fd, buf, sizeof(buf));
            if (n <= 0) break;
            rxQueue.emplace_back(buf, buf + n);
        }
    }
};
#endif

}  // namespace

std::unique_ptr<NetBackend> createNetBackend(const std::string &spec) {
    if (spec == "user") return std::make_unique<UserNetBackend>();
    if (spec.rfind("tap:", 0) == 0) {
#ifdef __linux__
        return std::make_unique<TapNetBackend>(spec.substr(4));
#else
        throw std::runtime_error("TAP networking is only supported on Linux");
#endif
    }
    throw std::runtime_error("unknown --net backend '" + spec + "' (expected 'user' or 'tap:IFACE')");
}
