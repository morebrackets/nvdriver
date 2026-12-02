/* SPDX-License-Identifier: MIT */
#ifndef NV_RS_HWMON_ADAPTER_H
#define NV_RS_HWMON_ADAPTER_H

#include <linux/types.h>

struct pci_dev;

/* Register/unregister a standard Linux /sys/class/hwmon sensor node per GPU. */
int nv_rs_hwmon_register(struct pci_dev *pdev);
void nv_rs_hwmon_unregister(struct pci_dev *pdev);

/* Called from Rust 1 Hz live telemetry tick to publish fresh readings to hwmon. */
void nv_rs_hwmon_update(u32 gpu_id,
                        u32 temp_c,
                        u32 power_mw,
                        u32 volt_uv,
                        u32 gpc_mhz,
                        u32 mem_mhz,
                        u32 gpu_util_pct,
                        u32 mem_util_pct);

/* Update per-GPU power cap and thermal limits (non-zero arguments replace current values). */
void nv_rs_hwmon_set_limits(u32 gpu_id,
                            u32 power_cap_mw,
                            u32 temp_max_c,
                            u32 temp_crit_c);

/* Record completion of a full telemetry poll so on-demand sysfs reads observe the 1 Hz cooldown. */
void nv_rs_hwmon_mark_polled(u32 gpu_id);

#endif
