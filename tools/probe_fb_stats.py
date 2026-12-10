#!/usr/bin/env python3
"""Read-only FB accounting probe for the stock driver and nvidia_rs: how the CPU-RM splits video memory.

    timeout -k 10 60 python3 tools/probe_fb_stats.py [GPU_INDEX] > fb-stats.json

It opens `/dev/nvidia*`, so it always runs under its own `timeout` with a kill-after interval (AGENTS.md section 2;
the trial script uses the same 60 s / 10 s), after the health checks there. The timeout ends a probe that waits
too long; it does not recover a task stuck in uninterruptible sleep (state D): a probe that times out is a stop
signal, not something to retry.

One RM client, a device and a subdevice on GPU `GPU_INDEX` (probe order, default 0), then three non-privileged
controls, then the client is freed. The GPU's device and subdevice instance come from
`NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2` (0x205) and its `/dev/nvidiaN` minor from `/proc/driver/nvidia/gpus/<bdf>/
information` (bdf from `NV0000_CTRL_CMD_GPU_GET_PCI_INFO`, 0x21b); none of them is assumed from the index.

* `NV2080_CTRL_CMD_FB_STATS_GET` (0x2080132f; 615.71.09 and later only, not queried on a 580 RM, whose result
  records it as unavailable): total, os, GSP carveout, misc reserved, and for CPU-RM and GSP-RM
  the reserved heap, its free part, the reserved memory and the per-owner reservation table
  (`rsvdBlockInfo`, filled by `memmgrCalcReservedFbSpaceHal` through `NV_FB_RSVD_BLOCK_LOG_ENTRY_ADD`);
* `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO` (0x20801320): the region table;
* `NV2080_CTRL_CMD_FB_GET_INFO_V2` (0x20801303): TOTAL_RAM_SIZE, HEAP_SIZE, HEAP_FREE, FB_TAX_SIZE_KB, HEAP_START.

The sequence is the one `nvidia-smi -L` issues on the stock 615.71.09 driver: version check, client, probed ids, PCI
info, open `/dev/nvidiaN` (the open initializes the GPU), attach ids, id info, register the device fd, device,
subdevice. The device node is open before the attach and id queries: stock `ATTACH_IDS` only checks the id against the
probed list (`cliresCtrlCmdGpuAttachIds_IMPL`), and `GET_ID_INFO_V2` answers NV_ERR_INVALID_ARGUMENT for a GPU no open
has initialized (`gpumgrGetGpuIdInfoV2` -> `gpumgrGetGpuFromId`, 615.71.09), so without the open the probe works only
while another process (e.g. X) holds the GPU.
Exit status: 0 when every query succeeded, 1 when the setup failed or no query succeeded, 2 when only some did, 3
when its own deadline (`DEADLINE_S`, below the callers' timeout) expired; the JSON written so far is still printed.
The deadline, like the timeout, cannot end a task in state D. Layouts are those of the 615.71.09 headers (compiled
offsets: FB_STATS_GET 9728 bytes, cpuFbInfo +32, gspFbInfo +4880, owner entries 24 bytes from +24 with rsvdSize +16;
FB region entries 56 bytes from +8, regionTag +52; NVOS64 48 bytes). Nothing is written to the GPU.
"""
import ctypes
import fcntl
import json
import os
import signal
import struct
import sys

NV_IOCTL = lambda nr, size: 0xC0000000 | (size << 16) | (ord("F") << 8) | nr  # noqa: E731
ESC_CHECK_VERSION = NV_IOCTL(0xD2, 72)
ESC_REGISTER_FD = NV_IOCTL(0xC9, 4)
ESC_FREE = NV_IOCTL(0x29, 16)
ESC_CONTROL = NV_IOCTL(0x2A, 32)
ESC_ALLOC = NV_IOCTL(0x2B, 48)


def buf(data):
    b = ctypes.create_string_buffer(bytes(data), len(data))
    return b, ctypes.addressof(b)


def ioctl(fd, req, data):
    b = bytearray(data)
    fcntl.ioctl(fd, req, b, True)
    return b


def alloc(ctl, root, parent, new, cls, params=None):
    # as nvidia-smi: a pointer to the class's parameters with paramsSize 0 (the RM copies them at the class's own
    # size: NV0080_ALLOC_PARAMETERS / NV2080_ALLOC_PARAMETERS, zero = device / subdevice 0); none for the client
    keep, addr = buf(params) if params is not None else (None, 0)
    b = ioctl(ctl, ESC_ALLOC, struct.pack("<IIII QQ III I", root, parent, new, cls, addr, 0, 0, 0, 0, 0))
    del keep
    return struct.unpack_from("<I", b, 8)[0], struct.unpack_from("<I", b, 40)[0]


def control(ctl, client, obj, cmd, size, init=b""):
    p, addr = buf(init.ljust(size, b"\0"))
    b = ioctl(ctl, ESC_CONTROL, struct.pack("<IIII QII", client, obj, cmd, 0, addr, size, 0))
    return struct.unpack_from("<I", b, 28)[0], p.raw


def stats_entry(raw, at):
    reserved_heap, reserved_heap_free, reserved = struct.unpack_from("<QQQ", raw, at)
    owners = {}
    for i in range(201):
        alloc_size, blocks, rsvd = struct.unpack_from("<QI4xQ", raw, at + 24 + 24 * i)
        if alloc_size or blocks or rsvd:
            owners[i + 1] = {"alloc": alloc_size, "blocks": blocks, "rsvd": rsvd}
    return {"reserved_heap": reserved_heap, "reserved_heap_free": reserved_heap_free, "reserved": reserved,
            "owners_by_tag_minus_min": owners}


def main() -> int:
    index = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    out = {}
    for path in ("/proc/driver/nvidia/version", "/proc/driver/nvidia_rs/version"):
        try:
            with open(path) as f:
                out["driver"] = f.readline().strip()
            break
        except OSError:
            pass
    ctl = os.open("/dev/nvidiactl", os.O_RDWR)
    dev = None
    client = 0
    try:
        # NV_RM_API_VERSION_CMD_QUERY ('2') returns the driver's version string; the strict check then registers it
        q = ioctl(ctl, ESC_CHECK_VERSION, struct.pack("<II64s", ord("2"), 0, b""))
        version = bytes(q[8:72]).split(b"\0", 1)[0]
        out["rm_api_version"] = version.decode(errors="replace")
        ioctl(ctl, ESC_CHECK_VERSION, struct.pack("<II64s", 0, 0, version))
        client, st = alloc(ctl, 0, 0, 0, 0)
        if st:
            out["error"] = f"client alloc {st:#x}"
            return 1
        st, probed = control(ctl, client, client, 0x214, 384)
        ids = [i for i in struct.unpack_from("<32I", probed) if i != 0xFFFFFFFF]
        if st or index >= len(ids):
            out["error"] = f"probed ids {st:#x} {ids}"
            return 1
        gpu = ids[index]
        out["gpu_id"] = hex(gpu)
        # NV0000_CTRL_GPU_GET_PCI_INFO_PARAMS: gpuId, domain, bus (u16), slot (u16); answered for a probed GPU
        st, raw = control(ctl, client, client, 0x21B, 12, struct.pack("<I", gpu))
        if st:
            out["error"] = f"pci info {gpu:#x}: {st:#x}"
            return 1
        domain, bus, slot = struct.unpack_from("<IHH", raw, 4)
        bdf = f"{domain:04x}:{bus:02x}:{slot:02x}.0"
        out["bdf"] = bdf
        minor = device_minor(bdf)
        if minor is None:
            out["error"] = f"no Device Minor for {bdf} in /proc/driver/nvidia/gpus"
            return 1
        out["device_minor"] = minor
        # held open until the end: the open initializes the GPU, and the id queries below need it initialized
        dev = os.open(f"/dev/nvidia{minor}", os.O_RDWR)
        st, _ = control(ctl, client, client, 0x215, 132, struct.pack("<32I", gpu, *([0xFFFFFFFF] * 31)))
        out["attach_status"] = st
        if st:
            out["error"] = f"attach {gpu:#x}: {st:#x}"
            return 1
        # NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS: gpuId, gpuFlags, deviceInstance, subDeviceInstance, ... (32 bytes)
        st, raw = control(ctl, client, client, 0x205, 32, struct.pack("<I", gpu))
        if st:
            out["error"] = f"id info {gpu:#x}: {st:#x}"
            return 1
        dev_inst, sub_inst = struct.unpack_from("<II", raw, 8)
        out["device_instance"], out["subdevice_instance"] = dev_inst, sub_inst
        ioctl(dev, ESC_REGISTER_FD, struct.pack("<i", ctl))
        # NV0080_ALLOC_PARAMETERS.deviceId / NV2080_ALLOC_PARAMETERS.subDeviceId (rest zero)
        device, st = alloc(ctl, client, client, 0x5AA50020, 0x80, struct.pack("<I", dev_inst).ljust(128, b"\0"))
        if st:
            out["error"] = f"device alloc {st:#x}"
            return 1
        sub, st = alloc(ctl, client, device, 0x5AA50030, 0x2080, struct.pack("<I", sub_inst).ljust(64, b"\0"))
        if st:
            out["error"] = f"subdevice alloc {st:#x}"
            return 1
        # FB_STATS_GET is exported by the 615.71.09 / 620 / 621 RM only (580.178.04 has no such control): on a 580 RM it
        # is not queried, and the result says so instead of passing a partial set for a complete baseline
        if out["rm_api_version"].startswith("580."):
            out["fb_stats"] = "unavailable: NV2080_CTRL_CMD_FB_STATS_GET is not exported by this RM API"
        else:
            st, raw = control(ctl, client, sub, 0x2080132F, 9728)
            out["fb_stats_status"] = st
        if out.get("fb_stats_status") == 0:
            total, os_size, gsp_carveout, misc = struct.unpack_from("<QQQQ", raw, 0)
            out["fb_stats"] = {"total": total, "os": os_size, "gsp_carveout": gsp_carveout, "misc_reserved": misc,
                               "cpu": stats_entry(raw, 32), "gsp": stats_entry(raw, 4880)}
        st, raw = control(ctl, client, sub, 0x20801320, 904)
        out["fb_regions_status"] = st
        if not st:
            regions = []
            for i in range(min(struct.unpack_from("<I", raw, 0)[0], 16)):
                at = 8 + 56 * i
                base, limit, reserved, perf = struct.unpack_from("<QQQI", raw, at)
                compressed, iso, protected = raw[at + 28], raw[at + 29], raw[at + 30]
                regions.append({"base": hex(base), "limit": hex(limit), "reserved": hex(reserved), "performance": perf,
                                "compressed": compressed, "iso": iso, "protected": protected,
                                "tag": struct.unpack_from("<I", raw, at + 52)[0]})
            out["fb_regions"] = regions
        indices = [8, 9, 0x16, 0x10, 0x1E]  # ..., HEAP_START (NV2080_CTRL_FB_INFO_INDEX_HEAP_START)
        st, raw = control(ctl, client, sub, 0x20801303, 4 + 8 * 128,
                          struct.pack("<I", len(indices)) + b"".join(struct.pack("<II", i, 0) for i in indices))
        out["fb_info_status"] = st
        if not st:
            out["fb_info_kib"] = {hex(i): struct.unpack_from("<I", raw, 8 + 8 * n)[0] for n, i in enumerate(indices)}
        ok = [out[k] == 0 for k in ("fb_stats_status", "fb_regions_status", "fb_info_status") if k in out]
        if not any(ok):
            out["error"] = "no FB query succeeded"
            return 1
        return 0 if all(ok) else 2
    finally:
        if client:
            try:
                ioctl(ctl, ESC_FREE, struct.pack("<IIII", client, client, client, 0))
            except OSError:
                pass
        if dev is not None:
            os.close(dev)
        os.close(ctl)
        print(json.dumps(out, indent=1))


def device_minor(bdf: str):
    """`Device Minor` of the GPU at `bdf` as the loaded driver reports it (stock and nvidia_rs alike)."""
    try:
        with open(f"/proc/driver/nvidia/gpus/{bdf}/information") as f:
            for line in f:
                key, _, value = line.partition(":")
                if key.strip() == "Device Minor":
                    return int(value.strip())
    except (OSError, ValueError):
        pass
    return None


DEADLINE_S = 45


class DeadlineExpired(Exception):
    pass


def _expired(_signum, _frame):
    raise DeadlineExpired


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, _expired)
    signal.alarm(DEADLINE_S)
    try:
        rc = main()
    except DeadlineExpired:
        print(f"probe_fb_stats: deadline of {DEADLINE_S} s expired", file=sys.stderr)
        rc = 3
    raise SystemExit(rc)
