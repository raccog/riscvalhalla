#pragma once

#include <array>
#include <cstdint>
#include <deque>
#include <memory>
#include <string>
#include <vector>

// Pluggable Ethernet frame backend shared by the C++ simulator's VirtIO-net
// device and the Verilator RTL RMII Ethernet PHY model.
//
// Frames are raw Ethernet II frames (destination MAC .. payload, without
// preamble/SFD or trailing 4-byte FCS).
class NetBackend {
public:
    virtual ~NetBackend() = default;

    // Guest -> network: send one Ethernet frame.
    virtual void sendFrame(const std::vector<uint8_t> &frame) = 0;

    // Network -> guest: pop the next received frame, or return false if none.
    virtual bool recvFrame(std::vector<uint8_t> &out) = 0;

    // Non-blocking check for whether an RX frame is ready.
    virtual bool hasRx() = 0;
};

// Creates a backend from a CLI spec:
//   "user"      -> built-in virtual gateway (10.0.2.2: DHCP, ARP, ICMP, HTTP/80)
//   "tap:IFACE" -> Linux /dev/net/tun TAP interface (IFF_TAP | IFF_NO_PI)
std::unique_ptr<NetBackend> createNetBackend(const std::string &spec);
