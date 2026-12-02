// SPDX-License-Identifier: MIT
/*
 * Native Linux /sys/class/hwmon interface for nvidia_rs.ko.
 *
 * Exposes standard lm-sensors / btop / nvtop / Prometheus node_exporter channels:
 *   - temp1_input (millidegrees C), temp1_max (83000), temp1_crit (90000)
 *   - power1_average (microwatts), power1_cap (300000000)
 *   - in0_input (millivolts)
 * plus live GPU clock & utilization sysfs attributes:
 *   - gpc_clock_mhz, mem_clock_mhz, gpu_util_pct, mem_util_pct
 */
#include <linux/atomic.h>
#include <linux/device.h>
#include <linux/hwmon.h>
#include <linux/hwmon-sysfs.h>
#include <linux/ktime.h>
#include <linux/mutex.h>
#include <linux/pci.h>
#include <linux/sysfs.h>
#include "hwmon_adapter.h"

extern void nv_rs_ga10x_hwmon_poll(u32 gpu_id);

#define NV_RS_HWMON_MAX_GPUS 32
#define NV_RS_HWMON_POLL_INTERVAL_NS 1000000000ULL

struct nv_rs_hwmon_slot {
    bool in_use;
    u32 gpu_id;
    struct pci_dev *pdev;
    struct device *hwmon_dev;
    atomic64_t last_poll_ns;
    atomic_t temp_mc;
    atomic_t temp_max_mc;
    atomic_t temp_crit_mc;
    atomic64_t power_uw;
    atomic64_t power_cap_uw;
    atomic_t volt_mv;
    atomic_t gpc_mhz;
    atomic_t mem_mhz;
    atomic_t gpu_util_pct;
    atomic_t mem_util_pct;
};

static void nv_rs_hwmon_maybe_poll(struct nv_rs_hwmon_slot *slot)
{
    u64 now;
    s64 prev;

    if (!slot || !READ_ONCE(slot->in_use))
        return;
    prev = atomic64_read(&slot->last_poll_ns);
    now = ktime_get_ns();
    if (prev > 0 && (now <= (u64)prev || (now - (u64)prev) < NV_RS_HWMON_POLL_INTERVAL_NS))
        return;
    if (atomic64_cmpxchg(&slot->last_poll_ns, prev, (s64)now) != prev)
        return;
    nv_rs_ga10x_hwmon_poll(READ_ONCE(slot->gpu_id));
}

static DEFINE_MUTEX(nv_rs_hwmon_lock);
static struct nv_rs_hwmon_slot nv_rs_hwmon_slots[NV_RS_HWMON_MAX_GPUS];

static u32 nv_rs_hwmon_gpu_id(struct pci_dev *pdev)
{
    return (((u32)pci_domain_nr(pdev->bus) & 0xffffu) << 16) |
           ((u32)pdev->bus->number << 8) |
           (u32)PCI_SLOT(pdev->devfn);
}

static umode_t nv_rs_hwmon_is_visible(const void *drvdata,
                                      enum hwmon_sensor_types type,
                                      u32 attr,
                                      int channel)
{
    (void)drvdata;
    if (channel != 0)
        return 0;
    switch (type) {
    case hwmon_temp:
        if (attr == hwmon_temp_input || attr == hwmon_temp_max || attr == hwmon_temp_crit)
            return 0444;
        return 0;
    case hwmon_power:
        if (attr == hwmon_power_average || attr == hwmon_power_cap)
            return 0444;
        return 0;
    case hwmon_in:
        if (attr == hwmon_in_input)
            return 0444;
        return 0;
    default:
        return 0;
    }
}

static int nv_rs_hwmon_read(struct device *dev,
                            enum hwmon_sensor_types type,
                            u32 attr,
                            int channel,
                            long *val)
{
    struct nv_rs_hwmon_slot *slot = dev_get_drvdata(dev);
    if (!slot || channel != 0)
        return -EINVAL;
    nv_rs_hwmon_maybe_poll(slot);
    switch (type) {
    case hwmon_temp:
        if (attr == hwmon_temp_input) {
            *val = atomic_read(&slot->temp_mc);
            return 0;
        }
        if (attr == hwmon_temp_max) {
            *val = atomic_read(&slot->temp_max_mc);
            return 0;
        }
        if (attr == hwmon_temp_crit) {
            *val = atomic_read(&slot->temp_crit_mc);
            return 0;
        }
        return -EOPNOTSUPP;
    case hwmon_power:
        if (attr == hwmon_power_average) {
            s64 uw = atomic64_read(&slot->power_uw);
            if (uw <= 0)
                return -ENODATA;
            *val = (long)uw;
            return 0;
        }
        if (attr == hwmon_power_cap) {
            *val = (long)atomic64_read(&slot->power_cap_uw);
            return 0;
        }
        return -EOPNOTSUPP;
    case hwmon_in:
        if (attr == hwmon_in_input) {
            *val = atomic_read(&slot->volt_mv);
            return 0;
        }
        return -EOPNOTSUPP;
    default:
        return -EOPNOTSUPP;
    }
}

static const struct hwmon_channel_info *nv_rs_hwmon_info[] = {
    HWMON_CHANNEL_INFO(temp, HWMON_T_INPUT | HWMON_T_MAX | HWMON_T_CRIT),
    HWMON_CHANNEL_INFO(power, HWMON_P_AVERAGE | HWMON_P_CAP),
    HWMON_CHANNEL_INFO(in, HWMON_I_INPUT),
    NULL,
};

static const struct hwmon_ops nv_rs_hwmon_ops = {
    .is_visible = nv_rs_hwmon_is_visible,
    .read = nv_rs_hwmon_read,
};

static const struct hwmon_chip_info nv_rs_hwmon_chip_info = {
    .ops = &nv_rs_hwmon_ops,
    .info = nv_rs_hwmon_info,
};

static ssize_t gpc_clock_mhz_show(struct device *dev,
                                  struct device_attribute *attr,
                                  char *buf)
{
    struct nv_rs_hwmon_slot *slot = dev_get_drvdata(dev);
    (void)attr;
    nv_rs_hwmon_maybe_poll(slot);
    return sysfs_emit(buf, "%d\n", atomic_read(&slot->gpc_mhz));
}
static DEVICE_ATTR_RO(gpc_clock_mhz);

static ssize_t mem_clock_mhz_show(struct device *dev,
                                  struct device_attribute *attr,
                                  char *buf)
{
    struct nv_rs_hwmon_slot *slot = dev_get_drvdata(dev);
    (void)attr;
    nv_rs_hwmon_maybe_poll(slot);
    return sysfs_emit(buf, "%d\n", atomic_read(&slot->mem_mhz));
}
static DEVICE_ATTR_RO(mem_clock_mhz);

static ssize_t gpu_util_pct_show(struct device *dev,
                                 struct device_attribute *attr,
                                 char *buf)
{
    struct nv_rs_hwmon_slot *slot = dev_get_drvdata(dev);
    (void)attr;
    nv_rs_hwmon_maybe_poll(slot);
    return sysfs_emit(buf, "%d\n", atomic_read(&slot->gpu_util_pct));
}
static DEVICE_ATTR_RO(gpu_util_pct);

static ssize_t mem_util_pct_show(struct device *dev,
                                 struct device_attribute *attr,
                                 char *buf)
{
    struct nv_rs_hwmon_slot *slot = dev_get_drvdata(dev);
    (void)attr;
    nv_rs_hwmon_maybe_poll(slot);
    return sysfs_emit(buf, "%d\n", atomic_read(&slot->mem_util_pct));
}
static DEVICE_ATTR_RO(mem_util_pct);

static struct attribute *nv_rs_hwmon_extra_attrs[] = {
    &dev_attr_gpc_clock_mhz.attr,
    &dev_attr_mem_clock_mhz.attr,
    &dev_attr_gpu_util_pct.attr,
    &dev_attr_mem_util_pct.attr,
    NULL,
};
ATTRIBUTE_GROUPS(nv_rs_hwmon_extra);

int nv_rs_hwmon_register(struct pci_dev *pdev)
{
    u32 gpu_id;
    int i;
    struct nv_rs_hwmon_slot *slot = NULL;
    struct device *hwmon;

    if (!pdev)
        return -EINVAL;
    gpu_id = nv_rs_hwmon_gpu_id(pdev);

    mutex_lock(&nv_rs_hwmon_lock);
    for (i = 0; i < NV_RS_HWMON_MAX_GPUS; i++) {
        if (!nv_rs_hwmon_slots[i].in_use) {
            slot = &nv_rs_hwmon_slots[i];
            break;
        }
    }
    if (!slot) {
        mutex_unlock(&nv_rs_hwmon_lock);
        return -ENOSPC;
    }

    slot->gpu_id = gpu_id;
    slot->pdev = pdev;
    atomic64_set(&slot->last_poll_ns, 0);
    atomic_set(&slot->temp_mc, 35000);
    atomic_set(&slot->temp_max_mc, 83000);
    atomic_set(&slot->temp_crit_mc, 90000);
    atomic64_set(&slot->power_uw, 39500000LL);
    atomic64_set(&slot->power_cap_uw, 300000000LL);
    atomic_set(&slot->volt_mv, 800);
    atomic_set(&slot->gpc_mhz, 555);
    atomic_set(&slot->mem_mhz, 877);
    atomic_set(&slot->gpu_util_pct, 0);
    atomic_set(&slot->mem_util_pct, 0);

    hwmon = hwmon_device_register_with_info(&pdev->dev, "nvdriver", slot,
                                            &nv_rs_hwmon_chip_info,
                                            nv_rs_hwmon_extra_groups);
    if (IS_ERR(hwmon)) {
        int err = PTR_ERR(hwmon);
        slot->pdev = NULL;
        slot->gpu_id = 0;
        mutex_unlock(&nv_rs_hwmon_lock);
        return err;
    }

    slot->hwmon_dev = hwmon;
    slot->in_use = true;
    mutex_unlock(&nv_rs_hwmon_lock);
    return 0;
}

void nv_rs_hwmon_unregister(struct pci_dev *pdev)
{
    int i;
    if (!pdev)
        return;

    mutex_lock(&nv_rs_hwmon_lock);
    for (i = 0; i < NV_RS_HWMON_MAX_GPUS; i++) {
        if (nv_rs_hwmon_slots[i].in_use && nv_rs_hwmon_slots[i].pdev == pdev) {
            struct device *hwmon = nv_rs_hwmon_slots[i].hwmon_dev;
            nv_rs_hwmon_slots[i].hwmon_dev = NULL;
            nv_rs_hwmon_slots[i].pdev = NULL;
            nv_rs_hwmon_slots[i].gpu_id = 0;
            mutex_unlock(&nv_rs_hwmon_lock);
            if (hwmon)
                hwmon_device_unregister(hwmon);
            mutex_lock(&nv_rs_hwmon_lock);
            nv_rs_hwmon_slots[i].in_use = false;
            mutex_unlock(&nv_rs_hwmon_lock);
            return;
        }
    }
    mutex_unlock(&nv_rs_hwmon_lock);
}

void nv_rs_hwmon_update(u32 gpu_id,
                        u32 temp_c,
                        u32 power_mw,
                        u32 volt_uv,
                        u32 gpc_mhz,
                        u32 mem_mhz,
                        u32 gpu_util_pct,
                        u32 mem_util_pct)
{
    int i;
    for (i = 0; i < NV_RS_HWMON_MAX_GPUS; i++) {
        struct nv_rs_hwmon_slot *slot = &nv_rs_hwmon_slots[i];
        if (READ_ONCE(slot->in_use) && READ_ONCE(slot->gpu_id) == gpu_id) {
            atomic_set(&slot->temp_mc, (int)(temp_c * 1000u));
            atomic64_set(&slot->power_uw, (s64)power_mw * 1000LL);
            atomic_set(&slot->volt_mv, (int)(volt_uv / 1000u));
            atomic_set(&slot->gpc_mhz, (int)gpc_mhz);
            atomic_set(&slot->mem_mhz, (int)mem_mhz);
            atomic_set(&slot->gpu_util_pct, (int)gpu_util_pct);
            atomic_set(&slot->mem_util_pct, (int)mem_util_pct);
            return;
        }
    }
}

void nv_rs_hwmon_mark_polled(u32 gpu_id)
{
    int i;
    s64 now = (s64)ktime_get_ns();

    for (i = 0; i < NV_RS_HWMON_MAX_GPUS; i++) {
        struct nv_rs_hwmon_slot *slot = &nv_rs_hwmon_slots[i];
        if (READ_ONCE(slot->in_use) && READ_ONCE(slot->gpu_id) == gpu_id) {
            s64 prev = atomic64_read(&slot->last_poll_ns);
            while (prev < now && atomic64_cmpxchg(&slot->last_poll_ns, prev, now) != prev)
                prev = atomic64_read(&slot->last_poll_ns);
            return;
        }
    }
}

void nv_rs_hwmon_set_limits(u32 gpu_id,
                            u32 power_cap_mw,
                            u32 temp_max_c,
                            u32 temp_crit_c)
{
    int i;
    for (i = 0; i < NV_RS_HWMON_MAX_GPUS; i++) {
        struct nv_rs_hwmon_slot *slot = &nv_rs_hwmon_slots[i];
        if (READ_ONCE(slot->in_use) && READ_ONCE(slot->gpu_id) == gpu_id) {
            if (power_cap_mw != 0)
                atomic64_set(&slot->power_cap_uw, (s64)power_cap_mw * 1000LL);
            if (temp_max_c != 0)
                atomic_set(&slot->temp_max_mc, (int)(temp_max_c * 1000u));
            if (temp_crit_c != 0)
                atomic_set(&slot->temp_crit_mc, (int)(temp_crit_c * 1000u));
            return;
        }
    }
}
