#!/usr/bin/env python3
"""Is Moonlight's video readable on the wire *inside* the tunnel?

Reads a pcap of the host's tailscale interface (raw IP, linktype 101 / 12) or eth0, takes UDP
payloads from source port 47998 (Sunshine video) and reports:
  - how many packets carry a plaintext RTP header (version 2: first byte 0x80/0x90),
  - how many contain an H.264 Annex-B start code followed by an SPS/PPS/IDR/slice NAL header.
Encrypted video (AES-GCM, lan/wan_encryption_mode) shows neither.
Usage: pcap_video.py capture.pcap
"""
import struct
import sys


def packets(path):
    with open(path, "rb") as f:
        hdr = f.read(24)
        magic = struct.unpack("<I", hdr[:4])[0]
        endian = "<" if magic in (0xA1B2C3D4, 0xA1B23C4D) else ">"
        linktype = struct.unpack(endian + "I", hdr[20:24])[0]
        while True:
            ph = f.read(16)
            if len(ph) < 16:
                return
            _, _, incl, _ = struct.unpack(endian + "IIII", ph)
            data = f.read(incl)
            if linktype == 1:  # Ethernet
                data = data[14:]
            elif linktype == 113:  # Linux cooked
                data = data[16:]
            yield data


def udp_payload(ip):
    if not ip or ip[0] >> 4 != 4 or ip[9] != 17:
        return None, None
    ihl = (ip[0] & 0xF) * 4
    sport, dport = struct.unpack(">HH", ip[ihl:ihl + 4])
    return sport, ip[ihl + 8:]


def main():
    total = rtp = nal = 0
    for ip in packets(sys.argv[1]):
        sport, pl = udp_payload(ip)
        if sport != 47998 or not pl:
            continue
        total += 1
        if pl[0] in (0x80, 0x90):
            rtp += 1
        for sc in (b"\x00\x00\x00\x01", b"\x00\x00\x01"):
            i = pl.find(sc)
            if i >= 0 and i + len(sc) < len(pl) and (pl[i + len(sc)] & 0x1F) in (1, 5, 7, 8):
                nal += 1
                break
    print(f"video packets: {total}, plaintext RTP header: {rtp}, with H.264 start code + NAL header: {nal}")
    if total:
        verdict = "PLAINTEXT" if rtp / total > 0.9 and nal > 0 else "ENCRYPTED/opaque"
        print(f"verdict: {verdict}")


if __name__ == "__main__":
    main()
