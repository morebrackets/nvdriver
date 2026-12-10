// SPDX-License-Identifier: MIT
#include <linux/acpi.h>
#include <linux/completion.h>
#include <linux/module.h>
#include <linux/pci.h>
#include "acpi_power_adapter.h"
#include "pci_adapter.h"

static DEFINE_MUTEX(rm_lock);
static DECLARE_COMPLETION(battery_update);
static DECLARE_COMPLETION(ac_update);
static atomic_t ac_updates = ATOMIC_INIT(0);
static atomic_t battery_updates = ATOMIC_INIT(0);

void nv_rs_rmapi_node_lock(void);
void nv_rs_rmapi_node_unlock(void);
int nv_rs_ga10x_set_power_source(u32 gpu_id, u32 on_battery, u32 *aux, bool *has_aux);
int nv_rs_ga10x_set_aux_power_state(u32 gpu_id, u32 state, u32 *aux, bool *has_aux);

void nv_rs_rmapi_node_lock(void)
{
    mutex_lock(&rm_lock);
}

void nv_rs_rmapi_node_unlock(void)
{
    mutex_unlock(&rm_lock);
}

void *nv_rs_pci_pdev(struct nv_rs_pci *pci)
{
    return pci;
}

int nv_rs_ga10x_set_power_source(u32 gpu_id, u32 on_battery, u32 *aux, bool *has_aux)
{
    *has_aux = false;
    /* Only observe updates to the EDU device at 00:01.0. */
    if (gpu_id != 1)
        return 0;
    if (on_battery) {
        atomic_inc(&battery_updates);
        complete(&battery_update);
    } else {
        atomic_inc(&ac_updates);
        complete(&ac_update);
    }
    return 0;
}

int nv_rs_ga10x_set_aux_power_state(u32 gpu_id, u32 state, u32 *aux, bool *has_aux)
{
    return -EOPNOTSUPP;
}

static int test_unregister_during_settle(struct pci_dev *primary)
{
    struct pci_dev *secondary = pci_get_device(0x1234, 0x11e8, pci_dev_get(primary));
    int rc;

    if (!secondary)
        return -ENODEV;
    rc = nv_rs_acpi_power_register(secondary);
    if (rc)
        goto put;
    nv_rs_acpi_sync_initial((struct nv_rs_pci *)secondary);
    reinit_completion(&battery_update);
    rc = ACPI_FAILURE(acpi_evaluate_object(NULL, "\\_SB.NVPA.HOLD", NULL, NULL)) ? -EIO : 0;
    acpi_os_wait_events_complete();
    nv_rs_acpi_power_unregister(secondary);
    if (rc)
        goto put;
    if (!wait_for_completion_timeout(&battery_update, msecs_to_jiffies(2000))) {
        pr_err("NV_RS_PSR_MISSED_AFTER_UNREGISTER: battery update lost during another device's unregister\n");
        rc = -EIO;
    }
put:
    pci_dev_put(secondary);
    return rc;
}

static int __init test_start(void)
{
    struct pci_dev *pdev;
    unsigned long long sample;
    int rc;

    /* The only device admitted here is QEMU EDU, never an NVIDIA GPU. */
    pdev = pci_get_device(0x1234, 0x11e8, NULL);
    if (!pdev)
        return -ENODEV;
    rc = nv_rs_acpi_power_init();
    if (rc)
        goto put;
    rc = nv_rs_acpi_power_register(pdev);
    if (rc)
        goto stop;
    rc = -EIO;
    nv_rs_acpi_sync_initial((struct nv_rs_pci *)pdev);
    if (atomic_read(&ac_updates) != 1 || atomic_read(&battery_updates) != 0)
        goto unregister;
    reinit_completion(&ac_update);
    if (ACPI_FAILURE(acpi_evaluate_object(NULL, "\\_SB.NVPA.UNPL", NULL, NULL)))
        goto unregister;
    if (!wait_for_completion_timeout(&battery_update, msecs_to_jiffies(2000))) {
        if (ACPI_SUCCESS(acpi_evaluate_integer(NULL, "\\_SB.NVPA.SRCE", NULL, &sample)) && sample == 0)
            pr_err("NV_RS_PSR_MISSED_BATTERY: _PSR settled after the first sample, no battery update\n");
        goto unregister;
    }
    if (atomic_read(&ac_updates) != 1 || atomic_read(&battery_updates) != 1)
        goto unregister;
    if (ACPI_FAILURE(acpi_evaluate_object(NULL, "\\_SB.NVPA.PLUG", NULL, NULL)))
        goto unregister;
    if (!wait_for_completion_timeout(&ac_update, msecs_to_jiffies(2000)))
        goto unregister;
    if (atomic_read(&ac_updates) != 2 || atomic_read(&battery_updates) != 1)
        goto unregister;
    rc = test_unregister_during_settle(pdev);
unregister:
    nv_rs_acpi_power_unregister(pdev);
stop:
    nv_rs_acpi_power_exit();
put:
    pci_dev_put(pdev);
    if (!rc)
        pr_info("NV_RS_PSR_RESAMPLE_PASS\n");
    return rc;
}

static void __exit test_stop(void) {}
module_init(test_start);
module_exit(test_stop);
MODULE_DESCRIPTION("Offline synthetic ACPI power-source regression");
MODULE_LICENSE("Dual MIT/GPL");
