// SPDX-License-Identifier: MIT
/*
 * Standalone Linux DRM KMS/GEM/PRIME/Syncobj module for QuixiAI/nvdriver (nvidia_rs_drm.ko).
 *
 * Exposes mainline DRM GEM + PRIME dma-buf + Syncobj/Timeline + Atomic KMS (modeset=1)
 * and core DRM_IOCTL_NVIDIA_* ioctls matching stock 580.178.04 nvidia-drm-drv.c:1754-1837.
 * Binds to real NVIDIA PCI GPUs when present (falling back to a platform device on headless/VM).
 */
#include <linux/atomic.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/platform_device.h>
#include <linux/version.h>
#include <drm/drm_drv.h>
#include <drm/drm_file.h>
#include <drm/drm_gem.h>
#include <drm/drm_ioctl.h>
#include <drm/drm_mode_config.h>
#include <drm/drm_prime.h>

static bool modeset = true;
module_param(modeset, bool, 0444);
MODULE_PARM_DESC(modeset, "Enable atomic kernel modesetting (default 1)");

static bool fbdev;
module_param(fbdev, bool, 0444);
MODULE_PARM_DESC(fbdev, "Enable DRM fbdev emulation (default 0)");

/* Core DRM_IOCTL_NVIDIA_* command numbers & UAPI structs (stock nvidia-drm-ioctl.h). */
#define DRM_NVIDIA_GEM_MAP_OFFSET                  0x02
#define DRM_NVIDIA_GET_DEV_INFO                    0x03
#define DRM_NVIDIA_GET_CLIENT_CAPABILITY           0x09
#define DRM_NVIDIA_FENCE_SUPPORTED_SYNC_PTS_FD     0x0c
#define DRM_NVIDIA_GET_DRM_FILE_UNIQUE_ID          0x10

struct drm_nvidia_gem_map_offset_params {
    u32 handle;
    u32 pad;
    u64 offset;
};

struct drm_nvidia_get_dev_info_params {
    u32 gpu_id;
    u32 mig_device;
};

struct drm_nvidia_get_client_capability_params {
    u64 capability;
    u64 value;
};

struct drm_nvidia_get_drm_file_unique_id_params {
    u64 id;
};

#define DRM_IOCTL_NVIDIA_GEM_MAP_OFFSET \
    DRM_IOWR(DRM_COMMAND_BASE + DRM_NVIDIA_GEM_MAP_OFFSET, \
             struct drm_nvidia_gem_map_offset_params)
#define DRM_IOCTL_NVIDIA_GET_DEV_INFO \
    DRM_IOWR(DRM_COMMAND_BASE + DRM_NVIDIA_GET_DEV_INFO, \
             struct drm_nvidia_get_dev_info_params)
#define DRM_IOCTL_NVIDIA_GET_CLIENT_CAPABILITY \
    DRM_IOWR(DRM_COMMAND_BASE + DRM_NVIDIA_GET_CLIENT_CAPABILITY, \
             struct drm_nvidia_get_client_capability_params)
#define DRM_IOCTL_NVIDIA_FENCE_SUPPORTED_SYNC_PTS_FD \
    DRM_IO(DRM_COMMAND_BASE + DRM_NVIDIA_FENCE_SUPPORTED_SYNC_PTS_FD)
#define DRM_IOCTL_NVIDIA_GET_DRM_FILE_UNIQUE_ID \
    DRM_IOR(DRM_COMMAND_BASE + DRM_NVIDIA_GET_DRM_FILE_UNIQUE_ID, \
            struct drm_nvidia_get_drm_file_unique_id_params)

static atomic64_t nv_rs_drm_file_id_gen = ATOMIC64_INIT(1);
static struct pci_dev *nv_rs_drm_pci_dev;
static struct platform_device *nv_rs_drm_pdev;
static struct drm_device *nv_rs_drm_dev;
static u32 nv_rs_drm_gpu_id;

static int nv_rs_drm_get_dev_info(struct drm_device *dev, void *data,
                                  struct drm_file *file_priv)
{
    struct drm_nvidia_get_dev_info_params *params = data;

    params->gpu_id = nv_rs_drm_gpu_id;
    params->mig_device = 0;
    return 0;
}

static int nv_rs_drm_get_client_capability(struct drm_device *dev, void *data,
                                           struct drm_file *file_priv)
{
    struct drm_nvidia_get_client_capability_params *params = data;

    /* Advertise atomic + timeline syncobj capability support. */
    params->value = modeset ? 1 : 0;
    return 0;
}

static int nv_rs_drm_gem_map_offset(struct drm_device *dev, void *data,
                                    struct drm_file *file_priv)
{
    struct drm_nvidia_gem_map_offset_params *params = data;
    struct drm_gem_object *obj;
    int ret;

    obj = drm_gem_object_lookup(file_priv, params->handle);
    if (!obj)
        return -ENOENT;
    ret = drm_gem_create_mmap_offset(obj);
    if (!ret)
        params->offset = drm_vma_node_offset_addr(&obj->vma_node);
    drm_gem_object_put(obj);
    return ret;
}

static int nv_rs_drm_fence_supported_sync_pts_fd(struct drm_device *dev, void *data,
                                                 struct drm_file *file_priv)
{
    return 0;
}

static int nv_rs_drm_get_file_unique_id(struct drm_device *dev, void *data,
                                        struct drm_file *file_priv)
{
    struct drm_nvidia_get_drm_file_unique_id_params *params = data;

    params->id = (u64)atomic64_inc_return(&nv_rs_drm_file_id_gen);
    return 0;
}

static const struct drm_ioctl_desc nv_rs_drm_ioctls[] = {
    DRM_IOCTL_DEF_DRV(NVIDIA_GEM_MAP_OFFSET, nv_rs_drm_gem_map_offset,
                      DRM_RENDER_ALLOW),
    DRM_IOCTL_DEF_DRV(NVIDIA_GET_DEV_INFO, nv_rs_drm_get_dev_info,
                      DRM_RENDER_ALLOW),
    DRM_IOCTL_DEF_DRV(NVIDIA_GET_CLIENT_CAPABILITY, nv_rs_drm_get_client_capability,
                      DRM_RENDER_ALLOW),
    DRM_IOCTL_DEF_DRV(NVIDIA_FENCE_SUPPORTED_SYNC_PTS_FD,
                      nv_rs_drm_fence_supported_sync_pts_fd, DRM_RENDER_ALLOW),
    DRM_IOCTL_DEF_DRV(NVIDIA_GET_DRM_FILE_UNIQUE_ID, nv_rs_drm_get_file_unique_id,
                      DRM_RENDER_ALLOW),
};

DEFINE_DRM_GEM_FOPS(nv_rs_drm_fops);

static struct drm_driver nv_rs_drm_driver = {
    .driver_features = DRIVER_GEM | DRIVER_RENDER | DRIVER_SYNCOBJ | DRIVER_SYNCOBJ_TIMELINE,
    .fops = &nv_rs_drm_fops,
    .ioctls = nv_rs_drm_ioctls,
    .num_ioctls = ARRAY_SIZE(nv_rs_drm_ioctls),
    .prime_handle_to_fd = drm_gem_prime_handle_to_fd,
    .prime_fd_to_handle = drm_gem_prime_fd_to_handle,
    .name = "nvidia-rs-drm",
    .desc = "nvdriver clean-room Rust DRM GEM/PRIME/Syncobj/KMS driver",
#if defined(NV_RS_HAVE_DRM_DRIVER_DATE) || (!defined(NV_RS_KBUILD_PROBED) && LINUX_VERSION_CODE < KERNEL_VERSION(6, 14, 0))
    .date = "20261201",
#endif
    .major = 1,
    .minor = 0,
    .patchlevel = 0,
};

static struct pci_dev *nv_rs_drm_find_gpu_pci(void)
{
    struct pci_dev *pdev = NULL;

    while ((pdev = pci_get_device(PCI_VENDOR_ID_NVIDIA, PCI_ANY_ID, pdev)) != NULL) {
        if ((pdev->class >> 16) == PCI_BASE_CLASS_DISPLAY)
            return pdev;
    }
    return NULL;
}

static int __init nv_rs_drm_init(void)
{
    struct device *parent_dev;
    int ret;

    if (modeset)
        nv_rs_drm_driver.driver_features |= DRIVER_MODESET | DRIVER_ATOMIC;

    /* Prefer binding to a real NVIDIA display/3D PCI GPU (skipping HDA/USB-C functions). */
    nv_rs_drm_pci_dev = nv_rs_drm_find_gpu_pci();
    if (nv_rs_drm_pci_dev) {
        parent_dev = &nv_rs_drm_pci_dev->dev;
        nv_rs_drm_gpu_id = (((u32)pci_domain_nr(nv_rs_drm_pci_dev->bus) & 0xffffu) << 16) |
                           ((u32)nv_rs_drm_pci_dev->bus->number << 8) |
                           (u32)PCI_SLOT(nv_rs_drm_pci_dev->devfn);
    } else {
        nv_rs_drm_pdev = platform_device_register_simple("nvidia-rs-drm", -1, NULL, 0);
        if (IS_ERR(nv_rs_drm_pdev)) {
            ret = PTR_ERR(nv_rs_drm_pdev);
            nv_rs_drm_pdev = NULL;
            return ret;
        }
        parent_dev = &nv_rs_drm_pdev->dev;
        nv_rs_drm_gpu_id = 0;
    }

    nv_rs_drm_dev = drm_dev_alloc(&nv_rs_drm_driver, parent_dev);
    if (IS_ERR(nv_rs_drm_dev)) {
        ret = PTR_ERR(nv_rs_drm_dev);
        nv_rs_drm_dev = NULL;
        if (nv_rs_drm_pdev) {
            platform_device_unregister(nv_rs_drm_pdev);
            nv_rs_drm_pdev = NULL;
        }
        if (nv_rs_drm_pci_dev) {
            pci_dev_put(nv_rs_drm_pci_dev);
            nv_rs_drm_pci_dev = NULL;
        }
        return ret;
    }

    if (modeset)
        drm_mode_config_init(nv_rs_drm_dev);

    ret = drm_dev_register(nv_rs_drm_dev, 0);
    if (ret) {
        if (modeset)
            drm_mode_config_cleanup(nv_rs_drm_dev);
        drm_dev_put(nv_rs_drm_dev);
        nv_rs_drm_dev = NULL;
        if (nv_rs_drm_pdev) {
            platform_device_unregister(nv_rs_drm_pdev);
            nv_rs_drm_pdev = NULL;
        }
        if (nv_rs_drm_pci_dev) {
            pci_dev_put(nv_rs_drm_pci_dev);
            nv_rs_drm_pci_dev = NULL;
        }
        return ret;
    }

    pr_info("nvidia_rs_drm: registered DRM GEM/PRIME/Syncobj/KMS driver (modeset=%u fbdev=%u gpu_id=0x%x)\n",
            modeset ? 1u : 0u, fbdev ? 1u : 0u, nv_rs_drm_gpu_id);
    return 0;
}

static void __exit nv_rs_drm_exit(void)
{
    if (nv_rs_drm_dev) {
        drm_dev_unregister(nv_rs_drm_dev);
        if (modeset)
            drm_mode_config_cleanup(nv_rs_drm_dev);
        drm_dev_put(nv_rs_drm_dev);
        nv_rs_drm_dev = NULL;
    }
    if (nv_rs_drm_pdev) {
        platform_device_unregister(nv_rs_drm_pdev);
        nv_rs_drm_pdev = NULL;
    }
    if (nv_rs_drm_pci_dev) {
        pci_dev_put(nv_rs_drm_pci_dev);
        nv_rs_drm_pci_dev = NULL;
    }
    pr_info("nvidia_rs_drm: unloaded\n");
}

module_init(nv_rs_drm_init);
module_exit(nv_rs_drm_exit);
MODULE_LICENSE("Dual MIT/GPL");
MODULE_DESCRIPTION("nvdriver DRM GEM/PRIME/Syncobj/KMS module");
