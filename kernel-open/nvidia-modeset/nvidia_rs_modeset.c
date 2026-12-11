// SPDX-License-Identifier: MIT
/*
 * Clean-room standalone kernel modeset module for nvdriver/nvdriver (nvidia_rs_modeset.ko).
 *
 * Implements:
 *  1. Live GSP-RM / Display RM session management via nvidia_rs.ko's exported
 *     nv_rs_modeset_* interface (0x0073 DispCommon, NvDisplay *70, DispSfUser *71,
 *     Core *7d, Window *7e channels, NV0073 connector/EDID/SOR discovery).
 *  2. Clean-room KAPI (`nv_rs_kms_get_ops`) exported directly to `nvidia_rs_drm.ko`:
 *     GPU discovery, connector/EDID enumeration, real page-backed GEM/scanout
 *     memory allocation & handle sharing, atomic head/window commit + vblank
 *     dispatch, and semaphore surface explicit-sync primitives.
 *  3. Userspace `/dev/nvidia-rs-modeset` chardev (symlinked to `/dev/nvidia-modeset`)
 *     implementing the exact 580.178.04 `NVKMS_IOCTL_IOWR` wrapper + `poll()`.
 */
#include <linux/atomic.h>
#include <linux/delay.h>
#include <linux/dma-buf.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/highmem.h>
#include <linux/io.h>
#include <linux/ioctl.h>
#include <linux/list.h>
#include <linux/miscdevice.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/mutex.h>
#include <linux/poll.h>
#include <linux/random.h>
#include <linux/rwsem.h>
#include <linux/scatterlist.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/sysfs.h>
#include <linux/uaccess.h>
#include <linux/version.h>
#include <linux/vmalloc.h>
#include <linux/wait.h>
#include <linux/workqueue.h>
#include <uapi/drm/drm_mode.h>

#include "nv_rs_kms_abi.h"

/* Exported by nvidia_rs.ko (modeset_iface_exports.c). */
extern u32 nv_rs_modeset_get_rm_ops(void *rm_ops);
extern int nv_rs_modeset_alloc_stack(void **sp);
extern void nv_rs_modeset_free_stack(void *sp);
extern u32 nv_rs_modeset_enumerate_gpus(void *gpu_info);
extern int nv_rs_modeset_open_gpu(u32 gpu_id, void *sp);
extern void nv_rs_modeset_close_gpu(u32 gpu_id, void *sp);
extern void nv_rs_modeset_op(void *sp, void *ops_cmd);
extern int nv_rs_modeset_set_callbacks(const void *cb);
extern int nv_rs_modeset_query_gpu_caps(u32 gpu_id, void *out_caps);
extern int nv_rs_modeset_register_irq_callback(u32 kind, u32 gpu_id,
					       u32 head_or_dpy_mask,
					       u32 rg_line_num,
					       unsigned long callback_fn,
					       unsigned long user_data);
extern bool nv_rs_modeset_unregister_irq_callback(u32 slot);
extern int nv_rs_modeset_vram_alloc(u32 gpu_id, u64 size, u64 align, u32 flags,
				    struct nv_rs_modeset_vram_alloc *out);
extern void nv_rs_modeset_vram_free(u32 gpu_id, u64 token);
extern int nv_rs_modeset_vram_bar1_info(u32 gpu_id, u64 vram_offset, u64 size,
					u64 *out_bar1_phys);
extern int nv_rs_modeset_bar1_map(u32 gpu_id, u64 vram_offset, u64 size,
				  u64 *out_bar1_phys, u64 *out_cookie);
extern void nv_rs_modeset_bar1_unmap(u32 gpu_id, u64 cookie);
extern void nv_rs_modeset_register_bar1_revoke(void (*fn)(u32 gpu_id));
extern int nv_rs_modeset_query_rm_mem(u32 h_client, u32 h_memory,
				      struct nv_rs_modeset_vram_alloc *out);
extern int nv_rs_modeset_acquire_rm_sysmem_pages(u32 h_client, u32 h_memory,
						 struct page ***out_pages,
						 u32 *out_page_count,
						 u64 *out_size,
						 u64 *out_pin_token);
extern int nv_rs_rmapi_register_kms_pages(u32 client, u32 device, u32 handle,
					  u32 gpu_id, struct page *const *pages,
					  u32 page_count);
extern void nv_rs_rmapi_os_release_kms_pages(u64 token);
extern int nv_rs_modeset_dma_alloc(u32 gpu_id, u64 size,
				   struct nv_rs_modeset_dma_buf *out);
extern void nv_rs_modeset_dma_free(struct nv_rs_modeset_dma_buf *buf);
extern u32 nv_rs_modeset_gsp_register_mem(u32 gpu_id, u32 h_client, u32 h_device,
					  u32 h_memory, u32 h_class,
					  u64 phys_addr, u64 size,
					  u32 pte_kind, u32 flags);
extern u32 nv_rs_modeset_gsp_alloc_ctxdma(u32 gpu_id, u32 h_client, u32 h_device,
					  u32 h_subdevice, u32 h_ctxdma,
					  u32 h_memory, u32 flags,
					  u64 offset, u64 limit);
extern u32 nv_rs_modeset_gsp_bind_ctxdma(u32 gpu_id, u32 h_client, u32 h_channel,
					 u32 h_ctxdma);
extern u32 nv_rs_nvkms_param_size_580(u32 cmd);
extern int nv_rs_nvkms_validate_alloc_device(u64 address, u32 size, u32 rm_device_id,
					     u32 mig_device);
extern int nv_rs_nvkms_validate_event_interest(u64 address, u32 size, u32 mask);
extern int nv_rs_nvkms_validate_alloc_swap_group(u64 address, u32 size, const u32 *head_masks);
extern int nv_rs_nvkms_validate_free_device(u64 address, u32 size, u32 device_handle);
extern int nv_rs_nvkms_validate_query_disp(u64 address, u32 size, u8 device_exists,
					   u32 disp_handle, u32 num_disps);
extern int nv_rs_nvkms_validate_query_framelock(u64 address, u32 size, u32 framelock_handle,
						u32 num_framelocks);
extern int nv_rs_nvkms_validate_get_next_event(u64 address, u32 size);
extern int nv_rs_nvkms_validate_free_swap_group(u64 address, u32 size, u32 device_handle,
						u32 swap_group_handle);
extern int nv_rs_nvkms_ownership_grab(u32 rm_device_id, u64 file_id, u32 device_handle);
extern int nv_rs_nvkms_ownership_release(u32 rm_device_id, u64 file_id, u32 device_handle);
extern u8 nv_rs_nvkms_ownership_is_owner(u32 rm_device_id, u64 file_id, u32 device_handle);
extern void nv_rs_nvkms_ownership_release_device(u64 file_id, u32 device_handle);
extern void nv_rs_nvkms_ownership_release_file(u64 file_id);
extern int nv_rs_nvkms_surface_register(u64 file_id, u32 device_handle, u32 rm_device_id,
					u8 use_fd, s32 plane0_fd, u64 plane0_offset,
					u32 plane0_pitch, u64 plane0_size, u32 width,
					u32 height, u32 layout, u32 format,
					u64 backing_token, u32 *out_surface_handle);
extern int nv_rs_nvkms_surface_unregister(u64 file_id, u32 device_handle, u32 surface_handle,
					  u8 skip_sync);
extern int nv_rs_nvkms_surface_grant(u64 owner_file_id, u32 device_handle, u32 surface_handle,
				     u64 grant_file_id);
extern int nv_rs_nvkms_surface_grant_rm_device(u64 grant_file_id, u32 *out_rm_device_id);
extern int nv_rs_nvkms_surface_acquire(u64 acquirer_file_id, u32 acquirer_device_handle,
				       u32 acquirer_rm_device_id, u64 grant_file_id,
				       u32 *out_surface_handle);
extern int nv_rs_nvkms_surface_release(u64 acquirer_file_id, u32 device_handle, u32 surface_handle);
extern void nv_rs_nvkms_surface_release_device(u64 file_id, u32 device_handle);
extern void nv_rs_nvkms_surface_release_file(u64 file_id);
extern u64 nv_rs_nvkms_surface_pop_reaped_backing(void);
extern int nv_rs_nvkms_validate_fbcon_disabled_userspace(u64 address, u32 size, u8 device_exists);
extern int nv_rs_nvkms_validate_set_cursor_image(u64 address, u32 size, u32 device_handle,
						 u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_move_cursor(u64 address, u32 size, u32 device_handle,
					    u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_set_lut(u64 address, u32 size, u32 device_handle,
					u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_check_lut_notifier(u64 address, u32 size, u32 device_handle,
						   u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_idle_base_channel(u64 address, u32 size, u32 device_handle,
						  u32 disp_handle, u32 head_mask);
extern int nv_rs_nvkms_validate_declare_dynamic_dpy_interest(u64 address, u32 size,
							     u32 device_handle, u32 disp_handle,
							     u32 dpy_id);
extern int nv_rs_nvkms_validate_grant_permissions(u64 address, u32 size, u32 device_handle,
						  s32 fd, u32 perm_type);
extern int nv_rs_nvkms_validate_acquire_permissions(u64 address, u32 size, u32 device_handle,
						    s32 fd);
extern int nv_rs_nvkms_validate_revoke_permissions(u64 address, u32 size, u32 device_handle,
						   u32 perm_type);
extern int nv_rs_nvkms_validate_query_dpy_crc32(u64 address, u32 size, u32 device_handle,
						u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_join_swap_group(u64 address, u32 size, u32 device_handle,
						u32 swap_group_handle);
extern int nv_rs_nvkms_validate_leave_swap_group(u64 address, u32 size, u32 device_handle,
						 u32 swap_group_handle);
extern int nv_rs_nvkms_validate_set_swap_group_clip_list(u64 address, u32 size, u32 device_handle,
							 u32 swap_group_handle, u32 n_clip_rects);
extern int nv_rs_nvkms_validate_enable_vblank_sync_object(u64 address, u32 size, u32 device_handle,
							  u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_disable_vblank_sync_object(u64 address, u32 size, u32 device_handle,
							   u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_notify_vblank(u64 address, u32 size, u32 device_handle,
					      u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_query_connector_static_data(u64 address, u32 size, u32 device_handle,
							    u32 disp_handle, u32 connector_handle);
extern int nv_rs_nvkms_validate_query_connector_dynamic_data(u64 address, u32 size, u32 device_handle,
							     u32 disp_handle, u32 connector_handle);
extern int nv_rs_nvkms_validate_query_dpy_static_data(u64 address, u32 size, u32 device_handle,
						      u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_query_dpy_dynamic_data(u64 address, u32 size, u32 device_handle,
						       u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_mode_index(u64 address, u32 size, u32 device_handle,
					   u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_mode(u64 address, u32 size, u32 device_handle,
				     u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_set_mode(u64 address, u32 size, u32 device_handle,
					 u32 requested_disps_bitmask);
extern int nv_rs_nvkms_validate_flip(u64 address, u32 size, u32 device_handle, u32 disp_handle);
extern int nv_rs_nvkms_validate_set_dpy_attribute(u64 address, u32 size, u32 device_handle,
						  u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_get_dpy_attribute(u64 address, u32 size, u32 device_handle,
						  u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_get_dpy_attribute_valid_values(u64 address, u32 size, u32 device_handle,
							       u32 disp_handle, u32 dpy_id);
extern int nv_rs_nvkms_validate_set_disp_attribute(u64 address, u32 size, u32 device_handle,
						   u32 disp_handle);
extern int nv_rs_nvkms_validate_get_disp_attribute(u64 address, u32 size, u32 device_handle,
						   u32 disp_handle);
extern int nv_rs_nvkms_validate_get_disp_attribute_valid_values(u64 address, u32 size, u32 device_handle,
								u32 disp_handle);
extern int nv_rs_nvkms_validate_set_framelock_attribute(u64 address, u32 size, u32 framelock_handle);
extern int nv_rs_nvkms_validate_get_framelock_attribute(u64 address, u32 size, u32 framelock_handle);
extern int nv_rs_nvkms_validate_get_framelock_attr_valid_values(u64 address, u32 size,
								     u32 framelock_handle);
extern int nv_rs_nvkms_validate_clear_unicast_event(u64 address, u32 size, s32 event_fd);
extern int nv_rs_nvkms_validate_get_3dvision_dongle_param_bytes(u64 address, u32 size,
								u32 device_handle, u32 disp_handle);
extern int nv_rs_nvkms_validate_set_3dvision_aegis_params(u64 address, u32 size,
							  u32 device_handle, u32 disp_handle);
extern int nv_rs_nvkms_validate_set_layer_position(u64 address, u32 size, u32 device_handle,
						   u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_register_deferred_request_fifo(u64 address, u32 size,
							       u32 device_handle, u32 surface_handle);
extern int nv_rs_nvkms_validate_unregister_deferred_request_fifo(u64 address, u32 size,
								 u32 device_handle, u32 fifo_handle);
extern int nv_rs_nvkms_validate_grant_swap_group(u64 address, u32 size, u32 device_handle,
						 u32 swap_group_handle, s32 fd);
extern int nv_rs_nvkms_validate_acquire_swap_group(u64 address, u32 size, u32 device_handle, s32 fd);
extern int nv_rs_nvkms_validate_release_swap_group(u64 address, u32 size, u32 device_handle,
						   u32 swap_group_handle);
extern int nv_rs_nvkms_validate_switch_mux(u64 address, u32 size, u32 device_handle, u32 disp_handle);
extern int nv_rs_nvkms_validate_get_mux_state(u64 address, u32 size, u32 device_handle, u32 disp_handle);
extern int nv_rs_nvkms_validate_set_fliplock_group(u64 address, u32 size, u32 device_handle,
						   u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_enable_vblank_sem_control(u64 address, u32 size, u32 device_handle,
							  u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_disable_vblank_sem_control(u64 address, u32 size, u32 device_handle,
							   u32 disp_handle, u32 head);
extern int nv_rs_nvkms_validate_accel_vblank_sem_controls(u64 address, u32 size, u32 device_handle,
							  u32 disp_handle);
extern int nv_rs_nvkms_validate_580_cmd_63(u64 address, u32 size, u32 device_handle);
extern int nv_rs_nvkms_validate_580_cmd_64(u64 address, u32 size, u32 device_handle);
extern int nv_rs_nvkms_mode_from_edid(const u8 *edid, u32 edid_len, u32 mode_index,
				      void *out_timing);
extern int nv_rs_nvkms_mode_validate(const void *timing, u32 max_w, u32 max_h,
				     u32 max_pclk_khz);
extern u32 nv_rs_nvkms_edid_name(const u8 *edid, u32 edid_len, u8 *out_name, u32 out_cap);
extern u8 nv_rs_nvkms_surface_exists(u64 file_id, u32 device_handle, u32 surface_handle);
extern int nv_rs_nvkms_validate_flip_580(u64 address, u32 size, u32 device_handle,
					 u64 p_flip_head, u32 num_flip_heads);
extern int nv_rs_nvkms_event_interest_ok(u64 address, u32 size, u32 mask);
extern int nv_rs_nvkms_perm_grant(u64 owner_file_id, u32 owner_device_handle, u32 rm_device_id,
				  u64 grant_file_id, u32 perm_type, const u8 *payload);
extern int nv_rs_nvkms_perm_grant_rm_dev(u64 grant_file_id, u32 *out_rm_device_id);
extern int nv_rs_nvkms_perm_acquire(u64 acquirer_file_id, u32 acquirer_device_handle,
				    u32 acquirer_rm_device_id, u64 grant_file_id,
				    u32 *out_perm_type, u8 *out_payload, u64 *out_pending_token);
extern void nv_rs_nvkms_perm_commit(u64 grant_file_id, u64 pending_token);
extern void nv_rs_nvkms_perm_rollback(u64 acquirer_file_id, u32 acquirer_device_handle,
				      u64 grant_file_id, u64 pending_token);
extern int nv_rs_nvkms_perm_revoke_expl(u64 owner_file_id, u32 rm_device_id,
					u32 perm_type, const u8 *payload);
extern int nv_rs_nvkms_perm_revoke(u64 owner_file_id, u32 rm_device_id,
				   u32 type_mask, u32 dpy_mask);
extern u8 nv_rs_nvkms_perm_has(u64 file_id, u32 rm_device_id, u32 perm_type);
extern int nv_rs_nvkms_fifo_register(u64 file_id, u32 device_handle, u32 surface_handle,
				     u32 *out_fifo_handle);
extern int nv_rs_nvkms_fifo_unregister(u64 file_id, u32 device_handle, u32 fifo_handle);
extern int nv_rs_nvkms_sg_alloc(u64 owner_file_id, u32 owner_device_handle, u32 rm_device_id,
				const u32 *head_masks, u32 num_disps, u32 num_heads,
				u32 *out_handle);
extern int nv_rs_nvkms_sg_free(u64 owner_file_id, u32 device_handle, u32 handle);
extern int nv_rs_nvkms_sg_grant(u64 owner_file_id, u32 device_handle, u32 handle,
				u64 grant_file_id);
extern int nv_rs_nvkms_sg_grant_rm_dev(u64 grant_file_id, u32 *out_rm_device_id);
extern int nv_rs_nvkms_sg_acquire(u64 acquirer_file_id, u32 acquirer_device_handle,
				  u32 acquirer_rm_device_id, u64 grant_file_id,
				  u32 *out_handle, u64 *out_pending_token);
extern void nv_rs_nvkms_sg_commit(u64 grant_file_id, u64 pending_token);
extern void nv_rs_nvkms_sg_rollback(u64 grant_file_id, u64 acquirer_file_id,
				    u32 device_handle, u32 handle, u64 pending_token);
extern int nv_rs_nvkms_sg_release(u64 acquirer_file_id, u32 device_handle, u32 handle);
extern int nv_rs_nvkms_sg_join(u64 file_id, u32 device_handle, u32 handle, u32 member_id);
extern int nv_rs_nvkms_sg_leave(u64 file_id, u32 device_handle, u32 handle, u32 member_id);
extern int nv_rs_nvkms_sg_set_clip(u64 file_id, u32 device_handle, u32 handle, u32 n_clip_rects);
extern int nv_rs_nvkms_dpy_attr_set(u32 rm_device_id, u32 dpy_id, u32 attr, s64 value);
extern int nv_rs_nvkms_dpy_attr_get(u32 rm_device_id, u32 dpy_id, u32 attr, s64 *out_val);
extern int nv_rs_nvkms_dpy_attr_valid(u32 attr, void *out_valid);
extern int nv_rs_nvkms_disp_attr_set(u32 rm_device_id, u32 disp_handle, u32 attr, s64 value);
extern int nv_rs_nvkms_disp_attr_get(u32 rm_device_id, u32 disp_handle, u32 attr, s64 *out_val);
extern int nv_rs_nvkms_disp_attr_valid(u32 attr, void *out_valid);
extern int nv_rs_nvkms_vblank_sync_en(u64 file_id, u32 device_handle, u32 rm_device_id,
				      u32 head, u32 *out_handle);
extern int nv_rs_nvkms_vblank_sync_dis(u64 file_id, u32 device_handle, u32 head, u32 handle);
extern int nv_rs_nvkms_vblank_sem_en(u64 file_id, u32 device_handle, u32 rm_device_id,
				     u32 head, u32 *out_handle);
extern int nv_rs_nvkms_vblank_sem_dis(u64 file_id, u32 device_handle, u32 head, u32 handle);
extern int nv_rs_nvkms_vblank_sem_accel(u32 rm_device_id, u32 head_mask);
extern int nv_rs_nvkms_fliplock_set(u32 rm_device_id, u32 head, u32 group_id);
extern int nv_rs_nvkms_mux_switch(u32 rm_device_id, u32 target_state);
extern int nv_rs_nvkms_mux_get(u32 rm_device_id, u32 *out_state);
extern int nv_rs_nvkms_cmd64_mark(u32 rm_device_id, u32 index);
extern int nv_rs_nvkms_decode_crc32_notifier(const u32 *words, u32 *comp_out,
					     u32 *rg_out, u32 *out_out);
extern void nv_rs_nvkms_state_rel_dev(u64 file_id, u32 device_handle);
extern void nv_rs_nvkms_state_rel_file(u64 file_id);

/* Matches Rust #[repr(C)] nv_rs_core::nvkms::modes::NvkmsModeTiming. */
struct nv_rs_nvkms_mode_timing {
	u32 pixel_clock_khz;
	u32 hdisplay;
	u32 hsync_start;
	u32 hsync_end;
	u32 htotal;
	u32 vdisplay;
	u32 vsync_start;
	u32 vsync_end;
	u32 vtotal;
	u32 flags;
	u32 width_mm;
	u32 height_mm;
	u16 image_size_mm[2];
	u32 refresh_mhz;
	u8  preferred;
	u8  source;
	u8  pad[2];
};

/* Matches Rust #[repr(C)] nv_rs_core::nvkms::state::NvkmsAttrValidValues. */
struct nv_rs_nvkms_attr_valid_values {
	u32 value_type;
	u32 flags;
	s64 min_or_mask;
	s64 max_val;
};

static bool virtual_display = true;
module_param(virtual_display, bool, 0444);
MODULE_PARM_DESC(virtual_display,
		 "Expose a virtual DP connector when no physical display is attached (default 1)");

static unsigned int virtual_heads = 1;
module_param(virtual_heads, uint, 0444);
MODULE_PARM_DESC(virtual_heads,
		 "Number of DisplayPort outputs on the virtual platform device (1-4, default 1)");

static unsigned int max_alloc_mb = 512;
module_param(max_alloc_mb, uint, 0644);
MODULE_PARM_DESC(max_alloc_mb,
		 "Maximum single KMS/GEM buffer allocation in MiB (default 512)");

static bool modeset_sysfs_compat = true;
module_param(modeset_sysfs_compat, bool, 0444);
MODULE_PARM_DESC(modeset_sysfs_compat,
		 "Expose /sys/module/nvidia_modeset when /dev/nvidia-modeset compat node is registered (default 1)");
static bool nv_rs_sysfs_nvidia_modeset_linked;

/* Exact rm_kernel_rmapi_op opcodes (580.178.04). */
#define NV_RM_OP_FREE       0x00U
#define NV_RM_OP_ALLOC      0x15U
#define NV_RM_OP_CONTROL    0x36U
#define NV_RM_OP_DUP_OBJECT 0x37U

/* Exact NV0073 control IDs (580.178.04 & 620.73.04 SDK headers). */
#define NV0073_CMD_SYSTEM_GET_NUM_HEADS       0x00730102U
#define NV0073_CMD_SYSTEM_GET_SUPPORTED       0x00730107U
#define NV0073_CMD_SYSTEM_GET_CONNECT_STATE   0x00730108U
#define NV0073_CMD_SYSTEM_GET_ACTIVE          0x0073010cU
#define NV0073_CMD_SYSTEM_GET_BOOT_DISPLAYS   0x0073011eU
#define NV0073_CMD_SPECIFIC_GET_TYPE          0x00730240U
#define NV0073_CMD_SPECIFIC_GET_EDID_V2       0x00730245U
#define NV0073_CMD_SPECIFIC_GET_CONNECTOR     0x00730250U
#define NV0073_CMD_DFP_GET_INFO               0x00731140U
#define NV0073_CMD_SPECIFIC_SET_HDMI_ENABLE   0x00730273U
#define NV0073_CMD_SPECIFIC_OR_GET_INFO       0x0073028bU
#define NV0073_CMD_SPECIFIC_SET_MONITOR_POWER 0x00730295U
#define NV0073_CMD_SPECIFIC_SET_HDMI_FRL_CFG  0x0073029aU
#define NV0073_CMD_DFP_ASSIGN_SOR             0x00731152U
#define NV0073_CMD_DP_CTRL                    0x00731343U
#define NV0073_CMD_DP_GET_CAPS                0x00731369U
#define NV0073_CMD_DP2X_LINK_TRAINING_CTRL    0x00731383U
#define NV5070_CMD_SET_SOR_FLUSH_MODE         0x50700457U

/* ABI-aware NV0073 parameter sizes (580.178.04 vs 620.73.04):
 * - DP_GET_CAPS (0x00731369): 60 B on R580, 64 B on GMCAPI/R620+ (ctrl0073dp.h:1725-1745).
 * - SYSTEM_GET_ACTIVE (0x0073010c): 16 B on R580, 20 B on GMCAPI/R620+ (ctrl0073system.h:664-670).
 */
#define NV0073_DP_GET_CAPS_SIZE_580           60U
#define NV0073_DP_GET_CAPS_SIZE_620           64U
#define NV0073_SYSTEM_GET_ACTIVE_SIZE_580     16U
#define NV0073_SYSTEM_GET_ACTIVE_SIZE_620     20U

/* NV0073_CTRL_SPECIFIC_GET_CONNECTOR_DATA type encodings. */
#define NV0073_CONN_TYPE_VGA      0x00U
#define NV0073_CONN_TYPE_DVI_I    0x30U
#define NV0073_CONN_TYPE_DVI_D    0x31U
#define NV0073_CONN_TYPE_DP_EXT   0x46U
#define NV0073_CONN_TYPE_DP_INT   0x47U
#define NV0073_CONN_TYPE_HDMI_A   0x61U
#define NV0073_CONN_TYPE_HDMI_C   0x63U

/* NvDisplay BAR0 user-area bases & pushbuffer ring constants (REA nv-modeset-kernel.o_binary). */
#define NV_UDISP_NVDISP_CORE_BASE      0x00680000U
#define NV_UDISP_NVDISP_NONCORE_BASE   0x0068f000U
#define NV_UDISP_CHANNEL_STRIDE        0x00001000U
#define NVDISP_PB_RING_BYTES           0x00001000U
#define NVDISP_PB_PUT_LIMIT            0x00000fd0U
#define NVDISP_PB_JUMP_0               0x20000000U

/* Exact NvDisplay Core / Window / CursorImm method byte offsets (580.178.04 REA). */
#define NVDISP_CORE_UPDATE             0x0200U
#define NVDISP_CORE_SOR_SET_CTRL_BASE  0x0300U
#define NVDISP_CORE_WIN_SET_CTRL_BASE  0x1000U
#define NVDISP_CORE_WIN_FMT_BOUNDS_OFF 0x0004U
#define NVDISP_CORE_WIN_MAX_SCALE_OFF  0x000cU
#define NVDISP_CORE_WIN_USAGE_BOUNDS_OFF 0x0010U
#define NVDISP_CORE_HEAD_BASE          0x2000U
#define NVDISP_HEAD_SET_CONTROL_OR     0x0004U
#define NVDISP_HEAD_SET_CONTROL        0x0008U
#define NVDISP_HEAD_SET_PCLK_FREQ      0x000cU
#define NVDISP_HEAD_SET_OUTPUT_SCALER  0x0014U
#define NVDISP_HEAD_SET_PCLK_CFG       0x001cU
#define NVDISP_HEAD_SET_DISPLAY_ID0    0x0020U
#define NVDISP_HEAD_SET_PCLK_MAX       0x0028U
#define NVDISP_HEAD_SET_MAX_OUT_SCALE  0x002cU
#define NVDISP_HEAD_SET_USAGE_BOUNDS   0x0030U
#define NVDISP_HEAD_SET_VP_POINT_IN    0x0048U
#define NVDISP_HEAD_SET_VP_SIZE_IN     0x004cU
#define NVDISP_HEAD_SET_VP_SIZE_OUT    0x0058U
#define NVDISP_HEAD_SET_VP_OUT_ADJUST  0x005cU
#define NVDISP_HEAD_SET_RASTER_SIZE    0x0064U
#define NVDISP_HEAD_SET_RASTER_SYNC    0x0068U
#define NVDISP_HEAD_SET_RASTER_BLK_END 0x006cU
#define NVDISP_HEAD_SET_RASTER_BLK_ST  0x0070U
#define NVDISP_HEAD_SET_CTX_CURSOR0    0x0088U
#define NVDISP_HEAD_SET_CTX_CURSOR1    0x008cU
#define NVDISP_HEAD_SET_OFF_CURSOR0    0x0090U
#define NVDISP_HEAD_SET_OFF_CURSOR1    0x0094U
#define NVDISP_HEAD_SET_STORAGE_CURSOR 0x0098U
#define NVDISP_HEAD_SET_CTRL_CURSOR    0x009cU
#define NVDISP_HEAD_SET_CTRL_CURSOR_COMP 0x00a0U
#define NVDISP_HEAD_SET_PCLK_FREQ_HI   0x00c0U
#define NVDISP_HEAD_SET_PCLK_MAX_HI    0x00c4U
#define NVDISP_HEAD_SET_CUR_ADDR_HI    0x0170U
#define NVDISP_HEAD_SET_CUR_ADDR_LO    0x0178U
#define NVDISP_HEAD_SET_MIN_FRAME_IDLE 0x0218U
#define NVDISP_HEAD_SET_HBLANK_DELAY   0x0364U
#define NVDISP_SCALE_FACTOR_1X_XY      0x04000400U

#define NVDISP_SOR_PROTO_SINGLE_TMDS_A 0x1U
#define NVDISP_SOR_PROTO_SINGLE_TMDS_B 0x2U
#define NVDISP_SOR_PROTO_DUAL_TMDS     0x5U
#define NVDISP_SOR_PROTO_DP_A          0x8U
#define NVDISP_SOR_PROTO_DP_B          0x9U
#define NVDISP_SOR_PROTO_HDMI_FRL      0xcU

#define NVDISP_WIN_UPDATE              0x0200U
#define NVDISP_WIN_SET_SIZE            0x0224U
#define NVDISP_WIN_SET_STORAGE         0x0228U
#define NVDISP_WIN_SET_PARAMS          0x022cU
#define NVDISP_WIN_SET_PLANAR_STRG0    0x0230U
#define NVDISP_WIN_SET_CTX_DMA_ISO0    0x0240U
#define NVDISP_WIN_SET_OFFSET_ISO0     0x0260U
#define NVDISP_WIN_SET_CROPPED_SIZE_IN 0x0298U
#define NVDISP_WIN_SET_SIZE_OUT        0x02a4U
#define NVDISP_WIN_SET_CONTROL         0x0308U
#define NVDISP_WIN_SET_SURF_HI_ISO0    0x0658U
#define NVDISP_WIN_SET_SURF_LO_ISO0    0x0670U

/* Standard DRM fourcc codes (inline so nvidia_rs_modeset.ko has zero DRM dependency). */
#define NV_FOURCC(a, b, c, d) \
	((u32)(a) | ((u32)(b) << 8) | ((u32)(c) << 16) | ((u32)(d) << 24))
#define NV_DRM_FMT_RGB565        NV_FOURCC('R', 'G', '1', '6')
#define NV_DRM_FMT_ARGB8888      NV_FOURCC('A', 'R', '2', '4')
#define NV_DRM_FMT_XRGB8888      NV_FOURCC('X', 'R', '2', '4')
#define NV_DRM_FMT_ABGR8888      NV_FOURCC('A', 'B', '2', '4')
#define NV_DRM_FMT_XBGR8888      NV_FOURCC('X', 'B', '2', '4')
#define NV_DRM_FMT_ABGR2101010   NV_FOURCC('A', 'B', '3', '0')
#define NV_DRM_FMT_XBGR2101010   NV_FOURCC('X', 'B', '3', '0')
#define NV_DRM_FMT_ABGR16161616F NV_FOURCC('A', 'B', '4', 'H')
#define NV_DRM_FMT_XBGR16161616F NV_FOURCC('X', 'B', '4', 'H')

/* RM handles allocated per display device. */
#define NV_KMS_H_CLIENT_BASE     0xc1d00000U
#define NV_KMS_H_DEVICE          0x00080001U
#define NV_KMS_H_SUBDEVICE       0x00080002U
#define NV_KMS_H_DISP_COMMON     0x00080003U
#define NV_KMS_H_NVDISPLAY       0x00080004U
#define NV_KMS_H_SF_USER         0x00080005U
#define NV_KMS_H_CORE_PB_MEM     0x00080008U
#define NV_KMS_H_CORE_PB_CTX     0x00080009U
#define NV_KMS_H_WIN_PB_MEM_BASE 0x00080010U
#define NV_KMS_H_WIN_PB_CTX_BASE 0x00080018U
#define NV_KMS_H_CORE_CH         0x00080020U
#define NV_KMS_H_WIN_CH_BASE     0x00080030U
#define NV_KMS_H_CURSOR_CH_BASE  0x00080040U
#define NV_KMS_H_CRC_MEM_BASE    0x00080050U
#define NV_KMS_H_CRC_CTX_BASE    0x00080058U
#define NVDISP_HEAD_SET_CONTEXT_DMA_CRC 0x0180U
#define NVDISP_HEAD_SET_CRC_CONTROL     0x0184U
#define NV_KMS_H_FB_MEM_BASE     0x00090000U
#define NV_KMS_H_FB_CTX_BASE     0x000a0000U

/* NV50VAIO_CHANNELDMA_ALLOCATION_PARAMETERS (40 bytes, REA RmAllocEvoChannel). */
struct nvdisp_dma_ch_alloc_params {
	u32 channel_instance;
	u32 h_object_buffer;
	u32 h_object_notify;
	u32 offset;
	u64 p_control;
	u32 flags;
	u32 initial_get_put_offset;
	u32 h_object_error;
	u32 pad;
};

/* NV50VAIO_CHANNELPIO_ALLOCATION_PARAMETERS (16 bytes, REA nvAllocCursorEvo). */
struct nvdisp_pio_ch_alloc_params {
	u32 channel_instance;
	u32 h_object_notify;
	u64 p_control;
};

/* Exact rm_kernel_rmapi_op command wrappers (580.178.04 `rm_kernel_rmapi_op`:
 * op=0x15 carries 48-byte NVOS64_PARAMETERS with `status` at +0x28). */
struct nv_rm_op_alloc_cmd {
	u32 op;
	u32 pad;
	u32 h_root;
	u32 h_parent;
	u32 h_new;
	u32 h_class;
	u64 p_alloc_params;
	u64 p_rights_requested;
	u32 params_size;
	u32 flags;
	u32 status;
	u32 pad2;
};

struct nv_rm_op_control_cmd {
	u32 op;
	u32 pad;
	u32 h_client;
	u32 h_object;
	u32 cmd;
	u32 flags;
	u64 params;
	u32 params_size;
	u32 status;
};

struct nv_rm_op_free_cmd {
	u32 op;
	u32 pad;
	u32 h_root;
	u32 h_parent;
	u32 h_old;
	u32 status;
};

struct nv_rm_op_dup_cmd {
	u32 op;
	u32 pad;
	u32 h_client;
	u32 h_parent;
	u32 h_object;
	u32 h_client_src;
	u32 h_object_src;
	u32 flags;
	u32 status;
	u32 pad2;
};

/* Exact NV0073 parameter structs matching 580.178.04 control_table.rs. */
struct nv0073_get_num_heads_params {
	u32 sub_device_instance;
	u32 flags;
	u32 num_heads;
};

struct nv0073_get_supported_params {
	u32 sub_device_instance;
	u32 display_mask;
	u32 display_mask_ddc;
};

/* NV0073_CTRL_SYSTEM_GET_CONNECT_STATE_PARAMS (0x00730108, 16 bytes, REA nvRmGetConnectedDpys). */
struct nv0073_get_connect_state_params {
	u32 sub_device_instance;
	u32 flags;
	u32 display_mask;
	u32 retry_time_ms;
};

struct nv0073_specific_get_type_params {
	u32 sub_device_instance;
	u32 display_id;
	u32 display_type;
};

struct nv0073_specific_get_edid_v2_params {
	u32 sub_device_instance;
	u32 display_id;
	u32 buffer_size;
	u32 flags;
	u8  edid_buffer[NV_RS_KMS_EDID_MAX_BYTES];
};

/* NV0073_CTRL_SPECIFIC_GET_CONNECTOR_DATA_PARAMS (0x00730250, 72 bytes, REA nvRmAllocDisplays). */
struct nv0073_connector_entry {
	u32 index;
	u32 type;
	u32 location;
};

struct nv0073_specific_get_connector_data_params {
	u32 sub_device_instance;
	u32 display_id;
	u32 flags;
	u32 ddc_partners;
	u32 count;
	struct nv0073_connector_entry data[4];
	u32 platform;
};

struct nv0073_dfp_get_info_params {
	u32 sub_device_instance;
	u32 display_id;
	u32 flags;
	u32 flags2;
};

/* Valid 128-byte VESA EDID 1.4 block for virtual/headless display testing (1920x1080@60). */
static const u8 nv_rs_virtual_edid[128] = {
#include "virtual_edid.inc"
};

struct nv_rs_kms_mem_entry {
	struct list_head link;
	struct nv_rs_kms_memory mem;
	u64 export_token;
	bool exported;
};

struct nv_rs_kms_semsurf_waiter {
	struct list_head link;
	unsigned long id;
	u64 index;
	u64 wait_value;
	nv_rs_kms_semsurf_cb_t cb;
	void *ctx;
	bool armed;
};

static atomic_long_t nv_rs_kms_waiter_id_gen = ATOMIC_LONG_INIT(0);

struct nv_rs_kms_semsurf {
	spinlock_t lock;
	u64 *values;
	u64 count;
	u32 rm_client;
	u32 rm_semsurf_handle;
	u32 rm_sem_mem_handle;
	u32 rm_max_mem_handle;
	struct list_head waiters;
};

struct nv_rs_modeset_file;

struct nv_rs_vblank_waiter {
	struct list_head link;
	struct nv_rs_modeset_file *owner_file;
	u32 owner_device_handle;
	struct file *ev_filp;
	u64 arm_seq;
	bool is_hw;
};

struct nv_rs_kms_head_state {
	struct nv_rs_kms_device *dev;
	u32 head;
	u8  active;
	atomic_t vblank_enabled;
	atomic_t hw_vblank_seen;
	u32 dpy_id;
	u32 vblank_seq;
	u32 flip_seq;
	u32 lut_seq;
	u32 cursor_surface_handle;
	s32 cursor_x;
	s32 cursor_y;
	s32 layer_x;
	s32 layer_y;
	int vblank_irq_slot;
	struct delayed_work vblank_work;
	struct list_head vblank_waiters;
	atomic_t vblank_waiters_count;
	atomic64_t hw_vblank_seq;
	spinlock_t vblank_work_lock;
	struct mutex vblank_deliver_lock;
	struct nv_rs_kms_mode_timings mode;
	/* Last programmed hardware display state so page flips skip full modeset/link training. */
	bool hw_active;
	u32  hw_dpy_id;
	u32  hw_sor;
	u32  hw_sor_proto;
	u64  hw_cursor_handle_id;
	u32  hw_cursor_w;
	u32  hw_fb_format;
	struct nv_rs_kms_mode_timings hw_mode;
	/* Per-head NVDisplay CRC32 DMA notifier (clc37dcrcnotif.h / nvkms-dma.c). */
	struct nv_rs_modeset_dma_buf crc_notifier_buf;
	u32 crc_notifier_ctxdma;
	bool crc_notifier_ready;
};

struct nv_rs_kms_device {
	struct list_head link;
	u32 refcount;
	u32 gpu_id;
	u32 h_client;
	bool rm_open;
	bool rm_disp_ready;
	bool hw_channels_ready;
	bool has_physical_connectors;
	bool connector_probe_ok;
	struct nv_rs_kms_gpu_caps caps;
	void __iomem *disp_bar0;
	struct nv_rs_modeset_dma_buf core_pb;
	u32 core_put;
	struct nv_rs_modeset_dma_buf win_pb[NV_RS_KMS_MAX_HEADS];
	u32 win_put[NV_RS_KMS_MAX_HEADS];
	bool win_ready[NV_RS_KMS_MAX_HEADS];
	bool cursor_ready[NV_RS_KMS_MAX_HEADS];
	u32 num_heads;
	u32 boot_display_mask;
	int hotplug_irq_slot;
	struct nv_rs_kms_head_state heads[NV_RS_KMS_MAX_HEADS];
	struct list_head mem_list;
	u64 bar1_revoke_epoch;
};

static DEFINE_MUTEX(nv_rs_kms_open_lock);
static DEFINE_MUTEX(nv_rs_kms_lock);
/*
 * Module-wide lock guarding Rust NVKMS global state tables (OwnershipTable,
 * SurfaceRegistry, PermissionTable, DeferredFifoRegistry, SwapGroupRegistry,
 * DisplayControlState).
 * Lock ordering: nv_rs_modeset_owner_lock -> f->lock -> nv_rs_kms_lock.
 * kms_close_device() is ALWAYS invoked with none of these locks held.
 */
static DEFINE_MUTEX(nv_rs_modeset_owner_lock);
/* Lock order: nv_rs_drm_lifecycle_rwsem (outer, probe/remove/suspend/resume) ->
 * nv_rs_drm_cbs_rwsem (inner, vblank/hotplug). Splitting lifecycle from vblank
 * prevents cancel_delayed_work_sync() in gpu_remove -> kms_close_device from
 * deadlocking against kms_vblank_work_fn() when kms_set_drm_callbacks(NULL) is
 * waiting for a write lock. */
static DECLARE_RWSEM(nv_rs_drm_lifecycle_rwsem);
static DECLARE_RWSEM(nv_rs_drm_cbs_rwsem);
static LIST_HEAD(nv_rs_kms_devices);
static atomic64_t nv_rs_kms_handle_gen = ATOMIC64_INIT(1);
static struct nv_rs_kms_drm_callbacks nv_rs_drm_cbs;
static bool nv_rs_drm_cbs_set;
static struct workqueue_struct *nv_rs_kms_wq;

/* ---- Low-level RM kernel op helpers ---- */

static u32 kms_rm_alloc_root(u32 *out_client)
{
	struct nv_rm_op_alloc_cmd cmd;

	memset(&cmd, 0, sizeof(cmd));
	cmd.op = NV_RM_OP_ALLOC;
	cmd.h_root = 0;
	cmd.h_parent = 0;
	cmd.h_new = 0;
	cmd.h_class = 0x0000U;
	cmd.p_alloc_params = 0;
	cmd.status = 0xffffU;
	nv_rs_modeset_op(NULL, &cmd);
	if (cmd.status == 0 && out_client)
		*out_client = cmd.h_new ? cmd.h_new : cmd.h_root;
	return cmd.status;
}

static u32 kms_rm_alloc_sized(u32 h_root, u32 h_parent, u32 h_new, u32 h_class,
			      void *params, u32 params_size)
{
	struct nv_rm_op_alloc_cmd cmd;

	memset(&cmd, 0, sizeof(cmd));
	cmd.op = NV_RM_OP_ALLOC;
	cmd.h_root = h_root;
	cmd.h_parent = h_parent;
	cmd.h_new = h_new;
	cmd.h_class = h_class;
	cmd.p_alloc_params = (u64)(uintptr_t)params;
	cmd.params_size = params_size;
	cmd.status = 0xffffU;
	nv_rs_modeset_op(NULL, &cmd);
	return cmd.status;
}

static u32 kms_rm_alloc(u32 h_root, u32 h_parent, u32 h_new, u32 h_class,
			void *params)
{
	return kms_rm_alloc_sized(h_root, h_parent, h_new, h_class, params, 0);
}

static u32 kms_rm_control(u32 h_client, u32 h_object, u32 ctrl_cmd,
			  void *params, u32 params_size)
{
	struct nv_rm_op_control_cmd cmd;

	memset(&cmd, 0, sizeof(cmd));
	cmd.op = NV_RM_OP_CONTROL;
	cmd.h_client = h_client;
	cmd.h_object = h_object;
	cmd.cmd = ctrl_cmd;
	cmd.params = (u64)(uintptr_t)params;
	cmd.params_size = params_size;
	cmd.status = 0xffffU;
	nv_rs_modeset_op(NULL, &cmd);
	return cmd.status;
}

static void kms_rm_free(u32 h_root, u32 h_parent, u32 h_old)
{
	struct nv_rm_op_free_cmd cmd;

	memset(&cmd, 0, sizeof(cmd));
	cmd.op = NV_RM_OP_FREE;
	cmd.h_root = h_root;
	cmd.h_parent = h_parent;
	cmd.h_old = h_old;
	nv_rs_modeset_op(NULL, &cmd);
}

static u32 kms_rm_dup(u32 h_client, u32 h_parent, u32 h_object,
		      u32 h_client_src, u32 h_object_src, u32 flags)
{
	struct nv_rm_op_dup_cmd cmd;

	memset(&cmd, 0, sizeof(cmd));
	cmd.op = NV_RM_OP_DUP_OBJECT;
	cmd.h_client = h_client;
	cmd.h_parent = h_parent;
	cmd.h_object = h_object;
	cmd.h_client_src = h_client_src;
	cmd.h_object_src = h_object_src;
	cmd.flags = flags;
	cmd.status = 0xffffU;
	nv_rs_modeset_op(NULL, &cmd);
	return cmd.status;
}

static unsigned long kms_vblank_delay_jiffies(const struct nv_rs_kms_head_state *hs)
{
	u64 clock_hz, ticks;
	u32 htotal, vtotal, flags;

	if (!hs)
		return msecs_to_jiffies(16);
	htotal = READ_ONCE(hs->mode.htotal);
	vtotal = READ_ONCE(hs->mode.vtotal);
	clock_hz = (u64)READ_ONCE(hs->mode.pixel_clock_khz) * 1000;
	if (!htotal || !vtotal || !clock_hz)
		return msecs_to_jiffies(16);

	/* DRM supplies full-frame totals. An interlaced field takes half a
	 * frame and double-scan repeats each line. Round only in timer ticks. */
	flags = READ_ONCE(hs->mode.flags);
	ticks = (u64)htotal * vtotal * HZ;
	if (flags & DRM_MODE_FLAG_INTERLACE)
		clock_hz *= 2;
	if (flags & DRM_MODE_FLAG_DBLSCAN)
		ticks *= 2;
	return max_t(unsigned long, div64_u64(ticks + clock_hz / 2, clock_hz), 1UL);
}

static void nv_rs_modeset_signal_unicast_file(struct file *ev_filp);

static void kms_vblank_work_fn(struct work_struct *work)
{
	struct nv_rs_kms_head_state *hs =
		container_of(to_delayed_work(work), struct nv_rs_kms_head_state, vblank_work);
	struct nv_rs_kms_device *dev = hs->dev;
	LIST_HEAD(pending);
	struct nv_rs_vblank_waiter *w, *tmp;
	u64 cur_hw_seq;
	bool keep_running;
	bool need_virtual_rearm = false;

	if (!dev)
		return;

	/* Hold vblank_deliver_lock across detach + delivery so FREE_DEVICE can
	 * synchronize with already-detached waiters without cancelling other clients. */
	mutex_lock(&hs->vblank_deliver_lock);
	mutex_lock(&nv_rs_kms_lock);
	cur_hw_seq = (u64)atomic64_read(&hs->hw_vblank_seq);
	list_for_each_entry_safe(w, tmp, &hs->vblank_waiters, link) {
		/* On physical heads, deliver only waiters armed BEFORE the IRQ that
		 * incremented hw_vblank_seq; newer waiters stay queued for the next IRQ. */
		if (!w->is_hw || w->arm_seq < cur_hw_seq) {
			list_move_tail(&w->link, &pending);
			atomic_dec(&hs->vblank_waiters_count);
		}
	}
	keep_running = atomic_read(&hs->vblank_enabled) != 0;
	if (!dev->has_physical_connectors && atomic_read(&hs->vblank_waiters_count) > 0)
		need_virtual_rearm = true;
	if (!keep_running && list_empty(&pending)) {
		mutex_unlock(&nv_rs_kms_lock);
		mutex_unlock(&hs->vblank_deliver_lock);
		return;
	}
	hs->vblank_seq++;
	mutex_unlock(&nv_rs_kms_lock);

	list_for_each_entry_safe(w, tmp, &pending, link) {
		list_del(&w->link);
		if (w->ev_filp) {
			nv_rs_modeset_signal_unicast_file(w->ev_filp);
			fput(w->ev_filp);
		}
		kfree(w);
	}
	mutex_unlock(&hs->vblank_deliver_lock);

	if (keep_running) {
		down_read(&nv_rs_drm_cbs_rwsem);
		if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.vblank)
			nv_rs_drm_cbs.vblank(dev->gpu_id, hs->head);
		up_read(&nv_rs_drm_cbs_rwsem);
	}

	if ((atomic_read(&hs->vblank_enabled) || need_virtual_rearm) && nv_rs_kms_wq) {
		unsigned long delay = kms_vblank_delay_jiffies(hs);

		/* Consume hw_vblank_seen on each work pass: while real HW vblank IRQs keep
		 * arriving, back off the synthetic timer to a watchdog interval; if HW IRQs
		 * stop and the watchdog expires, resume mode-rate cadence immediately. */
		if (!need_virtual_rearm && atomic_xchg(&hs->hw_vblank_seen, 0))
			delay = max_t(unsigned long, delay * 4UL, msecs_to_jiffies(100));
		queue_delayed_work(nv_rs_kms_wq, &hs->vblank_work, delay);
	}
}

static void kms_vblank_irq_trampoline(unsigned long user_data, u32 head)
{
	struct nv_rs_kms_device *dev = (struct nv_rs_kms_device *)user_data;

	if (!dev || head >= NV_RS_KMS_MAX_HEADS)
		return;
	atomic_set(&dev->heads[head].hw_vblank_seen, 1);
	atomic64_inc(&dev->heads[head].hw_vblank_seq);
	smp_mb__after_atomic();
	if ((atomic_read(&dev->heads[head].vblank_enabled) ||
	     atomic_read(&dev->heads[head].vblank_waiters_count) > 0) &&
	    nv_rs_kms_wq)
		mod_delayed_work(nv_rs_kms_wq, &dev->heads[head].vblank_work, 0);
}

static void nv_rs_modeset_broadcast_hotplug_event(u32 gpu_id, u32 dpy_mask);

static void kms_hotplug_irq_trampoline(unsigned long user_data, u32 dpy_mask)
{
	struct nv_rs_kms_device *dev = (struct nv_rs_kms_device *)user_data;

	if (!dev)
		return;
	nv_rs_modeset_broadcast_hotplug_event(dev->gpu_id, dpy_mask);
	down_read(&nv_rs_drm_cbs_rwsem);
	if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.hotplug)
		nv_rs_drm_cbs.hotplug(dev->gpu_id, dpy_mask);
	up_read(&nv_rs_drm_cbs_rwsem);
}

/* ---- Callbacks from nvidia_rs.ko ---- */

static void nv_rs_ms_cb_probe(const struct nv_rs_modeset_gpu_info *info)
{
	if (!info)
		return;
	down_read(&nv_rs_drm_lifecycle_rwsem);
	if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.gpu_probe)
		nv_rs_drm_cbs.gpu_probe(info->gpu_id);
	up_read(&nv_rs_drm_lifecycle_rwsem);
}

static void nv_rs_ms_cb_remove(u32 gpu_id)
{
	down_read(&nv_rs_drm_lifecycle_rwsem);
	if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.gpu_remove)
		nv_rs_drm_cbs.gpu_remove(gpu_id);
	up_read(&nv_rs_drm_lifecycle_rwsem);
}

static void nv_rs_ms_cb_suspend(u32 gpu_id)
{
	down_read(&nv_rs_drm_lifecycle_rwsem);
	if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.gpu_suspend)
		nv_rs_drm_cbs.gpu_suspend(gpu_id);
	up_read(&nv_rs_drm_lifecycle_rwsem);
}

static void nv_rs_ms_cb_resume(u32 gpu_id)
{
	down_read(&nv_rs_drm_lifecycle_rwsem);
	if (nv_rs_drm_cbs_set && nv_rs_drm_cbs.gpu_resume)
		nv_rs_drm_cbs.gpu_resume(gpu_id);
	up_read(&nv_rs_drm_lifecycle_rwsem);
}

static const struct nv_rs_modeset_callbacks nv_rs_ms_rm_callbacks = {
	.suspend = nv_rs_ms_cb_suspend,
	.resume  = nv_rs_ms_cb_resume,
	.remove  = nv_rs_ms_cb_remove,
	.probe   = nv_rs_ms_cb_probe,
};

/* ---- KAPI Implementation ---- */

static u32 kms_enumerate_gpus(u32 *gpu_ids, u32 max_gpus)
{
	struct nv_rs_modeset_gpu_info *infos;
	u32 count, i, out_n = 0;

	if (!gpu_ids || max_gpus == 0)
		return 0;
	infos = kcalloc(NV_RS_KMS_MAX_GPUS, sizeof(*infos), GFP_KERNEL);
	if (!infos)
		return 0;
	count = nv_rs_modeset_enumerate_gpus(infos);
	if (count > NV_RS_KMS_MAX_GPUS)
		count = NV_RS_KMS_MAX_GPUS;
	for (i = 0; i < count && out_n < max_gpus; i++)
		gpu_ids[out_n++] = infos[i].gpu_id;
	kfree(infos);
	return out_n;
}

static int kms_set_drm_callbacks(const struct nv_rs_kms_drm_callbacks *cb)
{
	/* Write-lock waits for any in-flight lifecycle (probe/remove/suspend/resume)
	 * callbacks first, then any in-flight hotplug/vblank callbacks before
	 * updating or clearing the table. */
	down_write(&nv_rs_drm_lifecycle_rwsem);
	down_write(&nv_rs_drm_cbs_rwsem);
	if (cb) {
		nv_rs_drm_cbs = *cb;
		nv_rs_drm_cbs_set = true;
	} else {
		memset(&nv_rs_drm_cbs, 0, sizeof(nv_rs_drm_cbs));
		nv_rs_drm_cbs_set = false;
	}
	up_write(&nv_rs_drm_cbs_rwsem);
	up_write(&nv_rs_drm_lifecycle_rwsem);
	if (!cb && nv_rs_kms_wq)
		flush_workqueue(nv_rs_kms_wq);
	return 0;
}

static int kms_find_device_instance_strict(u32 gpu_id, u32 *out_inst)
{
	struct nv_rs_modeset_gpu_info *infos;
	u32 count, i;
	int rc = -ENODEV;

	if (!out_inst)
		return -EINVAL;
	infos = kcalloc(NV_RS_KMS_MAX_GPUS, sizeof(*infos), GFP_KERNEL);
	if (!infos)
		return -ENOMEM;
	count = nv_rs_modeset_enumerate_gpus(infos);
	if (count > NV_RS_KMS_MAX_GPUS)
		count = NV_RS_KMS_MAX_GPUS;
	if (count == 0 && gpu_id == 0) {
		*out_inst = 0;
		rc = 0;
	} else {
		for (i = 0; i < count; i++) {
			if (infos[i].gpu_id == gpu_id) {
				*out_inst = i;
				rc = 0;
				break;
			}
		}
	}
	kfree(infos);
	return rc;
}

static u32 kms_find_device_instance(u32 gpu_id)
{
	u32 inst = 0;

	(void)kms_find_device_instance_strict(gpu_id, &inst);
	return inst;
}

static u32 kms_get_boot_displays(u32 h_client)
{
	struct {
		u32 sub_device_instance;
		u32 boot_display_mask;
	} params = { 0 };

	if (kms_rm_control(h_client, NV_KMS_H_DISP_COMMON,
			   NV0073_CMD_SYSTEM_GET_BOOT_DISPLAYS, &params, sizeof(params)) != 0)
		return 0;
	return params.boot_display_mask;
}

static void kms_init_rm_display_session(struct nv_rs_kms_device *dev)
{
	u32 h_client = 0;
	u8 dev_params[56];
	u32 dev_inst = kms_find_device_instance(dev->gpu_id);
	u32 sub_params = 0;
	u32 disp_params = 0;
	u32 st, h, head_count;
	struct nv0073_get_num_heads_params heads_p;

	/* Root client (NV01_ROOT_CLIENT = 0x0000): capture RM-assigned client handle. */
	st = kms_rm_alloc_root(&h_client);
	if (st != 0 || h_client == 0)
		return;
	dev->h_client = h_client;

	/* Device (0x0080): bind to the exact device instance matching dev->gpu_id. */
	memset(dev_params, 0, sizeof(dev_params));
	memcpy(dev_params, &dev_inst, sizeof(dev_inst));
	st = kms_rm_alloc(h_client, h_client, NV_KMS_H_DEVICE, 0x0080U, dev_params);
	if (st != 0)
		return;

	/* Subdevice (0x2080). */
	st = kms_rm_alloc(h_client, NV_KMS_H_DEVICE, NV_KMS_H_SUBDEVICE,
			  0x2080U, &sub_params);
	if (st != 0)
		return;

	/* NV04_DISPLAY_COMMON (0x0073) -> routed to GSP-RM on Turing-Blackwell. */
	st = kms_rm_alloc(h_client, NV_KMS_H_DEVICE, NV_KMS_H_DISP_COMMON,
			  0x0073U, NULL);
	if (st != 0)
		return;

	/* Arch NvDisplay object (e.g. 0xc570/0xc670/0xc770/0xc970/0xca70/0xcb70; 0-byte params). */
	if (dev->caps.disp_class != 0) {
		(void)disp_params;
		(void)kms_rm_alloc(h_client, NV_KMS_H_DEVICE, NV_KMS_H_NVDISPLAY,
				   dev->caps.disp_class, NULL);
	}
	if (dev->caps.sf_user_class != 0) {
		(void)kms_rm_alloc(h_client, NV_KMS_H_SUBDEVICE, NV_KMS_H_SF_USER,
				   dev->caps.sf_user_class, NULL);
	}

	/* Query hardware head count via NV0073_CTRL_CMD_SYSTEM_GET_NUM_HEADS. */
	memset(&heads_p, 0, sizeof(heads_p));
	st = kms_rm_control(h_client, NV_KMS_H_DISP_COMMON,
			    NV0073_CMD_SYSTEM_GET_NUM_HEADS,
			    &heads_p, sizeof(heads_p));
	if (st == 0 && heads_p.num_heads > 0 && heads_p.num_heads <= NV_RS_KMS_MAX_HEADS)
		dev->num_heads = heads_p.num_heads;
	dev->boot_display_mask = kms_get_boot_displays(h_client);

	head_count = dev->num_heads ? dev->num_heads : dev->caps.max_heads;
	if (head_count == 0 || head_count > NV_RS_KMS_MAX_HEADS)
		head_count = 1;

	/* Allocate DMA-coherent Core + per-head Window & CursorImm channels on display GPUs. */
	if (dev->caps.display_present && dev->caps.core_channel_class != 0 &&
	    dev->caps.window_channel_class != 0 &&
	    nv_rs_modeset_dma_alloc(dev->gpu_id, NVDISP_PB_RING_BYTES, &dev->core_pb) == 0) {
		struct nvdisp_dma_ch_alloc_params ch_p;
		struct nvdisp_pio_ch_alloc_params cur_p;

		if (nv_rs_modeset_gsp_register_mem(dev->gpu_id, h_client, NV_KMS_H_DEVICE,
						   NV_KMS_H_CORE_PB_MEM, 0x003eU,
						   dev->core_pb.dma_addr, dev->core_pb.size,
						   0, 0) == 0 &&
		    nv_rs_modeset_gsp_alloc_ctxdma(dev->gpu_id, h_client, NV_KMS_H_DEVICE,
						   NV_KMS_H_SUBDEVICE, NV_KMS_H_CORE_PB_CTX,
						   NV_KMS_H_CORE_PB_MEM, 0, 0,
						   dev->core_pb.size - 1) == 0) {
			memset(&ch_p, 0, sizeof(ch_p));
			ch_p.channel_instance = 0;
			ch_p.h_object_buffer = NV_KMS_H_CORE_PB_CTX;
			if (kms_rm_alloc(h_client, NV_KMS_H_NVDISPLAY, NV_KMS_H_CORE_CH,
					 dev->caps.core_channel_class, &ch_p) == 0) {
				for (h = 0; h < head_count; h++) {
					u32 h_pb_mem = NV_KMS_H_WIN_PB_MEM_BASE + h;
					u32 h_pb_ctx = NV_KMS_H_WIN_PB_CTX_BASE + h;

					if (nv_rs_modeset_dma_alloc(dev->gpu_id,
								    NVDISP_PB_RING_BYTES,
								    &dev->win_pb[h]) != 0)
						continue;
					if (nv_rs_modeset_gsp_register_mem(
						    dev->gpu_id, h_client, NV_KMS_H_DEVICE,
						    h_pb_mem, 0x003eU,
						    dev->win_pb[h].dma_addr,
						    dev->win_pb[h].size, 0, 0) != 0)
						continue;
					if (nv_rs_modeset_gsp_alloc_ctxdma(
						    dev->gpu_id, h_client, NV_KMS_H_DEVICE,
						    NV_KMS_H_SUBDEVICE, h_pb_ctx,
						    h_pb_mem, 0, 0,
						    dev->win_pb[h].size - 1) != 0)
						continue;
					memset(&ch_p, 0, sizeof(ch_p));
					ch_p.channel_instance = h;
					ch_p.h_object_buffer = h_pb_ctx;
					if (kms_rm_alloc(h_client, NV_KMS_H_NVDISPLAY,
							 NV_KMS_H_WIN_CH_BASE + h,
							 dev->caps.window_channel_class,
							 &ch_p) == 0) {
						dev->win_ready[h] = true;
						dev->hw_channels_ready = true;
						/* Allocate & bind per-head CRC32 DMA notifier (clc37dcrcnotif.h). */
						if (nv_rs_modeset_dma_alloc(
							    dev->gpu_id, PAGE_SIZE,
							    &dev->heads[h].crc_notifier_buf) == 0) {
							u32 h_crc_mem = NV_KMS_H_CRC_MEM_BASE + h;
							u32 h_crc_ctx = NV_KMS_H_CRC_CTX_BASE + h;

							memset(dev->heads[h].crc_notifier_buf.cpu_va,
							       0, PAGE_SIZE);
							if (nv_rs_modeset_gsp_register_mem(
								    dev->gpu_id, h_client,
								    NV_KMS_H_DEVICE, h_crc_mem,
								    0x003eU,
								    dev->heads[h].crc_notifier_buf.dma_addr,
								    dev->heads[h].crc_notifier_buf.size,
								    0, 0) == 0 &&
							    nv_rs_modeset_gsp_alloc_ctxdma(
								    dev->gpu_id, h_client,
								    NV_KMS_H_DEVICE,
								    NV_KMS_H_SUBDEVICE, h_crc_ctx,
								    h_crc_mem, 0, 0,
								    dev->heads[h].crc_notifier_buf.size - 1) == 0 &&
							    nv_rs_modeset_gsp_bind_ctxdma(
								    dev->gpu_id, h_client,
								    NV_KMS_H_CORE_CH,
								    h_crc_ctx) == 0) {
								dev->heads[h].crc_notifier_ctxdma =
									h_crc_ctx;
								dev->heads[h].crc_notifier_ready =
									true;
							} else {
								nv_rs_modeset_dma_free(
									&dev->heads[h].crc_notifier_buf);
							}
						}
					}
					if (dev->caps.cursor_channel_class != 0) {
						memset(&cur_p, 0, sizeof(cur_p));
						cur_p.channel_instance = h;
						if (kms_rm_alloc(h_client, NV_KMS_H_NVDISPLAY,
								 NV_KMS_H_CURSOR_CH_BASE + h,
								 dev->caps.cursor_channel_class,
								 &cur_p) == 0)
							dev->cursor_ready[h] = true;
					}
				}
			}
		}
	}

	dev->rm_disp_ready = true;
}

static struct nv_rs_kms_device *kms_dev_get(struct nv_rs_kms_device *dev)
{
	if (!dev)
		return NULL;
	mutex_lock(&nv_rs_kms_lock);
	if (dev->refcount == 0) {
		mutex_unlock(&nv_rs_kms_lock);
		return NULL;
	}
	dev->refcount++;
	mutex_unlock(&nv_rs_kms_lock);
	return dev;
}

static void kms_cancel_vblank_waiters(struct nv_rs_kms_device *dev,
				      struct nv_rs_modeset_file *owner_file,
				      u32 owner_device_handle, bool all)
{
	LIST_HEAD(dropped);
	struct nv_rs_vblank_waiter *w, *tmp;
	int i;

	if (!dev)
		return;
	mutex_lock(&nv_rs_kms_lock);
	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++) {
		list_for_each_entry_safe(w, tmp, &dev->heads[i].vblank_waiters, link) {
			if (all ||
			    (w->owner_file == owner_file &&
			     (owner_device_handle == 0 ||
			      w->owner_device_handle == owner_device_handle))) {
				list_move_tail(&w->link, &dropped);
				atomic_dec(&dev->heads[i].vblank_waiters_count);
			}
		}
	}
	mutex_unlock(&nv_rs_kms_lock);

	list_for_each_entry_safe(w, tmp, &dropped, link) {
		list_del(&w->link);
		if (w->ev_filp)
			fput(w->ev_filp);
		kfree(w);
	}

	/* Wait for any in-flight worker delivery pass that already detached a waiter
	 * for this device handle before FREE_DEVICE returns (without disturbing other
	 * clients' queued waiters). */
	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++) {
		mutex_lock(&dev->heads[i].vblank_deliver_lock);
		mutex_unlock(&dev->heads[i].vblank_deliver_lock);
	}
}

static int kms_open_device(u32 gpu_id, struct nv_rs_kms_device **out_dev)
{
	struct nv_rs_kms_device *dev, *existing;
	int i, rc;

	if (!out_dev)
		return -EINVAL;

	/* Serialize first-open initialization per GPU so concurrent openers share
	 * one hardware display session instead of initializing duplicates. */
	mutex_lock(&nv_rs_kms_open_lock);
	mutex_lock(&nv_rs_kms_lock);
	list_for_each_entry(existing, &nv_rs_kms_devices, link) {
		if (existing->gpu_id == gpu_id && existing->refcount > 0) {
			existing->refcount++;
			mutex_unlock(&nv_rs_kms_lock);
			mutex_unlock(&nv_rs_kms_open_lock);
			*out_dev = existing;
			return 0;
		}
	}
	mutex_unlock(&nv_rs_kms_lock);

	dev = kzalloc(sizeof(*dev), GFP_KERNEL);
	if (!dev) {
		mutex_unlock(&nv_rs_kms_open_lock);
		return -ENOMEM;
	}

	dev->refcount = 1;
	dev->gpu_id = gpu_id;
	dev->hotplug_irq_slot = -1;
	INIT_LIST_HEAD(&dev->mem_list);
	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++) {
		dev->heads[i].dev = dev;
		dev->heads[i].head = (u32)i;
		atomic_set(&dev->heads[i].vblank_enabled, 0);
		atomic_set(&dev->heads[i].vblank_waiters_count, 0);
		atomic64_set(&dev->heads[i].hw_vblank_seq, 0);
		spin_lock_init(&dev->heads[i].vblank_work_lock);
		mutex_init(&dev->heads[i].vblank_deliver_lock);
		dev->heads[i].vblank_irq_slot = -1;
		INIT_LIST_HEAD(&dev->heads[i].vblank_waiters);
		INIT_DELAYED_WORK(&dev->heads[i].vblank_work, kms_vblank_work_fn);
	}

	if (gpu_id != 0) {
		rc = nv_rs_modeset_query_gpu_caps(gpu_id, &dev->caps);
		if (rc == 0) {
			if (nv_rs_modeset_open_gpu(gpu_id, NULL) == 0) {
				dev->rm_open = true;
				kms_init_rm_display_session(dev);
			}
		} else {
			/* Fallback defaults for non-registered / synthetic PCI device. */
			dev->caps.gpu_id = gpu_id;
			dev->caps.display_present = 1;
			dev->caps.max_heads = 2;
			dev->caps.max_sors = 4;
			dev->caps.max_windows = 4;
			dev->caps.generic_page_kind = 0x06;
			dev->caps.page_kind_generation = 2;
			dev->caps.sector_layout = 1;
		}
	} else {
		/* Headless / QEMU platform fallback device. */
		dev->caps.gpu_id = 0;
		dev->caps.display_present = 1;
		dev->caps.max_heads = virtual_heads;
		dev->caps.max_sors = virtual_heads;
		dev->caps.max_windows = 2 * virtual_heads;
		dev->caps.generic_page_kind = 0x06;
		dev->caps.page_kind_generation = 2;
		dev->caps.sector_layout = 1;
	}

	if (dev->num_heads == 0) {
		dev->num_heads = dev->caps.max_heads;
		if (dev->num_heads == 0 || dev->num_heads > NV_RS_KMS_MAX_HEADS)
			dev->num_heads = 1;
	}

	/* Map NvDisplay user area (0x680000..0x6e0000: Core, Window, WindowImm, CursorImm). */
	if (dev->caps.display_present && dev->caps.bar0_phys != 0 &&
	    dev->caps.bar0_size >= (NV_UDISP_NVDISP_CORE_BASE + 0x60000ULL)) {
		dev->disp_bar0 = ioremap(dev->caps.bar0_phys + NV_UDISP_NVDISP_CORE_BASE,
					 0x60000UL);
	}

	if (dev->rm_open) {
		dev->hotplug_irq_slot = nv_rs_modeset_register_irq_callback(
			1, gpu_id, 0xffffffffU, 0,
			(unsigned long)kms_hotplug_irq_trampoline,
			(unsigned long)dev);
		for (i = 0; i < (int)dev->num_heads && i < NV_RS_KMS_MAX_HEADS; i++) {
			dev->heads[i].vblank_irq_slot = nv_rs_modeset_register_irq_callback(
				2, gpu_id, (u32)i, 0,
				(unsigned long)kms_vblank_irq_trampoline,
				(unsigned long)dev);
		}
	}

	mutex_lock(&nv_rs_kms_lock);
	list_add_tail(&dev->link, &nv_rs_kms_devices);
	mutex_unlock(&nv_rs_kms_lock);
	mutex_unlock(&nv_rs_kms_open_lock);

	*out_dev = dev;
	return 0;
}

static void kms_init_mem_entry_sync(struct nv_rs_kms_mem_entry *entry)
{
	mutex_init(&entry->mem.bar1_lock);
	mutex_init(&entry->mem.bar1_revoke_lock);
	INIT_LIST_HEAD(&entry->mem.bar1_revokers);
}

static void kms_destroy_mem_entry_sync(struct nv_rs_kms_mem_entry *entry)
{
	mutex_destroy(&entry->mem.bar1_lock);
	mutex_destroy(&entry->mem.bar1_revoke_lock);
}

static void kms_zap_mem_bar1_revokers(struct nv_rs_kms_memory *mem)
{
	struct nv_rs_kms_bar1_revoker *rev;

	/* Mark revoked under bar1_lock so any in-flight fault finishes vmf_insert_pfn()
	 * before we zap all VMAs via unmap_mapping_range(), and any subsequent fault
	 * observes bar1_revoked == true and returns VM_FAULT_SIGBUS. */
	mutex_lock(&mem->bar1_lock);
	mem->bar1_revoked = true;
	mutex_unlock(&mem->bar1_lock);

	mutex_lock(&mem->bar1_revoke_lock);
	list_for_each_entry(rev, &mem->bar1_revokers, link) {
		if (rev->revoke)
			rev->revoke(rev);
	}
	mutex_unlock(&mem->bar1_revoke_lock);
}

static void kms_free_memory_entry(struct nv_rs_kms_device *dev,
				  struct nv_rs_kms_mem_entry *entry)
{
	u32 i;

	if (!entry)
		return;
	if (entry->mem.is_vidmem) {
		if (entry->mem.bar1_cookie)
			kms_zap_mem_bar1_revokers(&entry->mem);
		if (entry->mem.kmap_addr) {
			iounmap((void __iomem __force *)entry->mem.kmap_addr);
			entry->mem.kmap_addr = NULL;
		}
		if (dev && entry->mem.bar1_cookie) {
			nv_rs_modeset_bar1_unmap(dev->gpu_id, entry->mem.bar1_cookie);
			entry->mem.bar1_cookie = 0;
			entry->mem.bar1_phys = 0;
		}
		if (dev && entry->mem.rm_ctxdma_handle && dev->h_client) {
			kms_rm_free(dev->h_client, NV_KMS_H_DEVICE,
				    entry->mem.rm_ctxdma_handle);
			entry->mem.rm_ctxdma_handle = 0;
		}
		if (dev && entry->mem.rm_mem_handle && dev->h_client) {
			kms_rm_free(dev->h_client, NV_KMS_H_DEVICE,
				    entry->mem.rm_mem_handle);
			entry->mem.rm_mem_handle = 0;
		}
		if (dev && entry->mem.vram_token) {
			nv_rs_modeset_vram_free(dev->gpu_id, entry->mem.vram_token);
			entry->mem.vram_token = 0;
		}
		kms_destroy_mem_entry_sync(entry);
		kfree(entry);
		return;
	}
	if (entry->mem.kmap_addr) {
		vunmap(entry->mem.kmap_addr);
		entry->mem.kmap_addr = NULL;
	}
	/* Release KMS page references before dropping the RM allocation retention / handle
	 * so an imported 0x003e allocation cannot return pages to the sysmem reuse pool
	 * while KMS still holds page references. */
	if (entry->mem.pages) {
		for (i = 0; i < entry->mem.page_count; i++) {
			if (entry->mem.pages[i])
				put_page(entry->mem.pages[i]);
		}
		kvfree(entry->mem.pages);
		entry->mem.pages = NULL;
	}
	if (entry->mem.sysmem_pin_token) {
		nv_rs_rmapi_os_release_kms_pages(entry->mem.sysmem_pin_token);
		entry->mem.sysmem_pin_token = 0;
	}
	if (dev && entry->mem.rm_ctxdma_handle && dev->h_client) {
		kms_rm_free(dev->h_client, NV_KMS_H_DEVICE,
			    entry->mem.rm_ctxdma_handle);
		entry->mem.rm_ctxdma_handle = 0;
	}
	if (dev && entry->mem.rm_mem_handle && dev->h_client) {
		kms_rm_free(dev->h_client, NV_KMS_H_DEVICE,
			    entry->mem.rm_mem_handle);
		entry->mem.rm_mem_handle = 0;
	}
	kms_destroy_mem_entry_sync(entry);
	kfree(entry);
}

static void kms_close_device(struct nv_rs_kms_device *dev)
{
	struct nv_rs_kms_mem_entry *entry, *tmp;
	int i;

	if (!dev)
		return;

	mutex_lock(&nv_rs_kms_lock);
	if (dev->refcount > 1) {
		dev->refcount--;
		mutex_unlock(&nv_rs_kms_lock);
		return;
	}
	dev->refcount = 0;
	list_del_init(&dev->link);
	mutex_unlock(&nv_rs_kms_lock);

	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++) {
		atomic_set(&dev->heads[i].vblank_enabled, 0);
		if (dev->heads[i].vblank_irq_slot >= 0) {
			nv_rs_modeset_unregister_irq_callback(
				(u32)dev->heads[i].vblank_irq_slot);
			dev->heads[i].vblank_irq_slot = -1;
		}
	}
	if (dev->hotplug_irq_slot >= 0) {
		nv_rs_modeset_unregister_irq_callback((u32)dev->hotplug_irq_slot);
		dev->hotplug_irq_slot = -1;
	}
	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++)
		cancel_delayed_work_sync(&dev->heads[i].vblank_work);
	kms_cancel_vblank_waiters(dev, NULL, 0, true);

	mutex_lock(&nv_rs_kms_lock);
	list_for_each_entry_safe(entry, tmp, &dev->mem_list, link) {
		list_del(&entry->link);
		kms_free_memory_entry(dev, entry);
	}
	mutex_unlock(&nv_rs_kms_lock);

	if (dev->disp_bar0) {
		iounmap(dev->disp_bar0);
		dev->disp_bar0 = NULL;
	}

	if (dev->h_client != 0) {
		kms_rm_free(dev->h_client, 0, dev->h_client);
		dev->h_client = 0;
	}
	if (dev->core_pb.os_handle)
		nv_rs_modeset_dma_free(&dev->core_pb);
	for (i = 0; i < NV_RS_KMS_MAX_HEADS; i++) {
		dev->heads[i].crc_notifier_ready = false;
		dev->heads[i].crc_notifier_ctxdma = 0;
		if (dev->heads[i].crc_notifier_buf.os_handle)
			nv_rs_modeset_dma_free(&dev->heads[i].crc_notifier_buf);
		if (dev->win_pb[i].os_handle)
			nv_rs_modeset_dma_free(&dev->win_pb[i]);
	}
	if (dev->rm_open) {
		nv_rs_modeset_close_gpu(dev->gpu_id, NULL);
		dev->rm_open = false;
	}
	kfree(dev);
}

static int kms_get_gpu_caps(struct nv_rs_kms_device *dev,
			    struct nv_rs_kms_gpu_caps *out_caps)
{
	if (!dev || !out_caps)
		return -EINVAL;
	*out_caps = dev->caps;
	out_caps->max_heads = (u8)dev->num_heads;
	return 0;
}

static u32 kms_map_nv0073_connector_type(u32 nv0073_type, u32 disp_type,
					 u8 *out_internal)
{
	*out_internal = 0;
	switch (nv0073_type) {
	case NV0073_CONN_TYPE_DP_INT:
		*out_internal = 1;
		return NV_RS_KMS_CONN_EDP;
	case NV0073_CONN_TYPE_DP_EXT:
		return NV_RS_KMS_CONN_DP;
	case NV0073_CONN_TYPE_HDMI_A:
	case NV0073_CONN_TYPE_HDMI_C:
		return NV_RS_KMS_CONN_HDMI;
	case NV0073_CONN_TYPE_DVI_I:
	case NV0073_CONN_TYPE_DVI_D:
		return NV_RS_KMS_CONN_DVI;
	case NV0073_CONN_TYPE_VGA:
		return NV_RS_KMS_CONN_VGA;
	default:
		if (disp_type == 1)
			return NV_RS_KMS_CONN_VGA;
		return NV_RS_KMS_CONN_DP;
	}
}

/* A registered GPU keeps its single headless fallback. Only the platform device
 * exposes the configurable virtual topology. */
static u32 kms_virtual_connector_count(const struct nv_rs_kms_device *dev)
{
	if (!virtual_display || dev->has_physical_connectors)
		return 0;
	return dev->gpu_id == 0 ? dev->num_heads : 1;
}

static int kms_query_connectors(struct nv_rs_kms_device *dev,
				struct nv_rs_kms_connector_info *out_conns,
				u32 max_conns, u32 *out_count)
{
	u32 supported_mask = 0;
	u32 connected_mask = 0;
	u32 count = 0;
	u32 head_mask;
	u32 bit;
	bool probe_ok = false;

	if (!dev || !out_conns || !out_count || max_conns == 0)
		return -EINVAL;

	head_mask = (dev->num_heads >= 32) ? 0xffffffffU : ((1U << dev->num_heads) - 1U);

	if (dev->rm_disp_ready) {
		struct nv0073_get_supported_params sup;
		struct nv0073_get_connect_state_params conn;

		memset(&sup, 0, sizeof(sup));
		if (kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
				   NV0073_CMD_SYSTEM_GET_SUPPORTED,
				   &sup, sizeof(sup)) == 0) {
			supported_mask = sup.display_mask;
			probe_ok = true;
		} else if (dev->has_physical_connectors) {
			/* Preserve physical-display classification on transient RM probe failure
			 * so DRM hardware commits are never silently disabled. */
			*out_count = 0;
			return -EIO;
		}
		if (supported_mask != 0) {
			u32 retries;
			bool conn_state_ok = false;

			/* Record physical-connector presence as soon as GET_SUPPORTED reports
			 * hardware displays so a transient GET_CONNECT_STATE failure never leaves
			 * has_physical_connectors == false on a new device. */
			dev->has_physical_connectors = true;
			for (retries = 0; retries < 5; retries++) {
				u32 st;

				memset(&conn, 0, sizeof(conn));
				conn.display_mask = supported_mask;
				st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
						    NV0073_CMD_SYSTEM_GET_CONNECT_STATE,
						    &conn, sizeof(conn));
				if (st == 0) {
					connected_mask = conn.display_mask;
					conn_state_ok = true;
					break;
				}
				if (st != 0x55U) /* NV_ERR_NOT_READY */
					break;
				msleep(conn.retry_time_ms ? min_t(u32, conn.retry_time_ms, 100U) : 20U);
			}
			if (!conn_state_ok) {
				*out_count = 0;
				return -EIO;
			}
		}
	}

	for (bit = 0; bit < 32 && count < max_conns; bit++) {
		u32 dpy_id = 1U << bit;
		struct nv_rs_kms_connector_info *c;
		struct nv0073_specific_get_type_params tp;
		struct nv0073_specific_get_connector_data_params cd;
		u32 nv_conn_type = 0;

		if (!(supported_mask & dpy_id))
			continue;

		c = &out_conns[count];
		memset(c, 0, sizeof(*c));
		c->dpy_id = dpy_id;
		c->physical_index = U32_MAX; /* GET_CONNECTOR may not supply an index. */
		c->sor_index = count % (dev->caps.max_sors ? dev->caps.max_sors : 4);
		c->possible_heads = head_mask;
		c->connected = (connected_mask & dpy_id) ? 1 : 0;

		memset(&tp, 0, sizeof(tp));
		tp.display_id = dpy_id;
		if (kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
				   NV0073_CMD_SPECIFIC_GET_TYPE, &tp, sizeof(tp)) == 0)
			c->display_type = (u8)tp.display_type;

		memset(&cd, 0, sizeof(cd));
		cd.display_id = dpy_id;
		if (kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
				   NV0073_CMD_SPECIFIC_GET_CONNECTOR,
				   &cd, sizeof(cd)) == 0 && cd.count > 0) {
			nv_conn_type = cd.data[0].type;
			c->physical_index = cd.data[0].index;
		}
		c->type = kms_map_nv0073_connector_type(nv_conn_type,
							tp.display_type,
							&c->internal);
		count++;
	}

	if (!dev->rm_disp_ready || probe_ok) {
		dev->has_physical_connectors = (count > 0);
		dev->connector_probe_ok = true;
	}

	if (dev->rm_disp_ready && !probe_ok) {
		*out_count = 0;
		return -EIO;
	}

	/* Headless/VM virtual display fallback when no physical display connectors exist. */
	if (count == 0) {
		u32 virtual_count = min(max_conns, kms_virtual_connector_count(dev));

		for (; count < virtual_count; count++) {
			struct nv_rs_kms_connector_info *c = &out_conns[count];

			memset(c, 0, sizeof(*c));
			c->dpy_id = BIT(count);
			c->physical_index = count;
			c->sor_index = count;
			c->possible_heads = head_mask;
			c->type = NV_RS_KMS_CONN_DP;
			c->display_type = 2u; /* NV0073_CTRL_SPECIFIC_DISPLAY_TYPE_DFP */
			c->connected = 1;
		}
	}

	*out_count = count;
	return 0;
}

static int kms_get_edid(struct nv_rs_kms_device *dev, u32 dpy_id,
			u8 *buf, u32 buf_len, u32 *out_len)
{
	struct nv0073_specific_get_edid_v2_params *edid;
	u32 st;

	if (!dev || !buf || !out_len || buf_len < 128)
		return -EINVAL;
	*out_len = 0;

	if (dev->rm_disp_ready && dev->has_physical_connectors) {
		edid = kzalloc(sizeof(*edid), GFP_KERNEL);
		if (!edid)
			return -ENOMEM;
		edid->display_id = dpy_id;
		edid->buffer_size = min_t(u32, buf_len, NV_RS_KMS_EDID_MAX_BYTES);
		st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
				    NV0073_CMD_SPECIFIC_GET_EDID_V2,
				    edid, sizeof(*edid));
		if (st == 0 && edid->buffer_size >= 128 &&
		    edid->buffer_size <= buf_len) {
			memcpy(buf, edid->edid_buffer, edid->buffer_size);
			*out_len = edid->buffer_size;
			kfree(edid);
			return 0;
		}
		kfree(edid);
		return -ENODATA;
	}

	if (is_power_of_2(dpy_id) && dpy_id < BIT(kms_virtual_connector_count(dev))) {
		memcpy(buf, nv_rs_virtual_edid, sizeof(nv_rs_virtual_edid));
		*out_len = sizeof(nv_rs_virtual_edid);
		return 0;
	}
	return -ENODATA;
}

extern int nv_rs_rmapi_register_external_sgt(u32 client, u32 device, u32 handle,
					     u32 gpu_id,
					     const struct sg_table *sgt,
					     u64 size,
					     void (*release_fn)(void *),
					     void *release_priv,
					     struct module *release_owner);

/* Registers a page-backed fallback buffer under `dev->h_client` (class 0x0071) so
 * `0x00003d05` (`EXPORT_OBJECT_TO_FD`) and `0x00003d06` (`IMPORT_OBJECT_FROM_FD`)
 * preserve both RM-exportable ownership and recoverable CPU `struct page *` backing
 * when dynamic BAR1 cannot map a VRAM buffer. Coherency/no-bounce is enforced by
 * `nv_rs_rmapi_register_kms_pages()` (rejecting non-coherent or SWIOTLB-bounced
 * devices so GEM CPU mmap writes can never diverge from GPU DMA views). */
static int kms_attach_sysmem_rm_handle(struct nv_rs_kms_device *dev,
				       struct nv_rs_kms_mem_entry *entry)
{
	u32 h_mem = NV_KMS_H_FB_MEM_BASE + (u32)(entry->mem.handle_id & 0xffffU);
	int ret;

	ret = nv_rs_rmapi_register_kms_pages(dev->h_client, NV_KMS_H_DEVICE, h_mem,
					     dev->gpu_id, entry->mem.pages,
					     entry->mem.page_count);
	if (ret)
		return ret;
	entry->mem.rm_mem_handle = h_mem;
	return 0;
}

static struct nv_rs_kms_memory *kms_alloc_memory(struct nv_rs_kms_device *dev,
						 u64 size, u8 block_linear,
						 u8 compressible, u32 flags)
{
	struct nv_rs_kms_mem_entry *entry;
	u64 aligned_size, max_bytes;
	u32 page_count, i;

	if (!dev || size == 0)
		return NULL;

	max_bytes = (u64)max_alloc_mb << 20;
	aligned_size = PAGE_ALIGN(size);
	if (aligned_size == 0 || aligned_size > max_bytes)
		return NULL;

	page_count = (u32)(aligned_size >> PAGE_SHIFT);
	entry = kzalloc(sizeof(*entry), GFP_KERNEL);
	if (!entry)
		return NULL;
	kms_init_mem_entry_sync(entry);

	/*
	 * Prefer RM-owned BAR1-mappable GPU VRAM (`0x0040` NV01_MEMORY_LOCAL_USER) when an
	 * active RM display client is open so `0x00003d05` (`EXPORT_OBJECT_TO_FD`) finds the
	 * object in Node's RM handle table, falling back to `nv_rs_modeset_vram_alloc` or
	 * page-backed sysmem.
	 */
	if (dev->rm_disp_ready && dev->h_client != 0 && dev->caps.bar1_phys != 0 &&
	    !(flags & 1U)) {
		u64 hid = (u64)atomic64_inc_return(&nv_rs_kms_handle_gen);
		u32 slot = (u32)(hid & 0xffffU);
		u32 h_mem = NV_KMS_H_FB_MEM_BASE + slot;
		u32 h_ctx = NV_KMS_H_FB_CTX_BASE + slot;
		u8 mp[128];
		u32 owner_tag = 0x4b4d5300U; /* "KMS\0" */
		u32 alloc_flags = 0x00008000U; /* NVOS32_ALLOC_FLAGS_MAP_NOT_REQUIRED */
		u32 alloc_attr = (2U << 27) | (2U << 23); /* CONTIGUOUS | VIDMEM | PAGE_64K */
		u32 req_pte_kind = block_linear ? dev->caps.generic_page_kind : 0U;
		u64 req_align = 65536ULL;
		u32 st;

		memset(mp, 0, sizeof(mp));
		memcpy(mp + 0x00, &owner_tag, 4);
		memcpy(mp + 0x08, &alloc_flags, 4);
		memcpy(mp + 0x18, &alloc_attr, 4);
		memcpy(mp + 0x20, &req_pte_kind, 4);
		memcpy(mp + 0x40, &aligned_size, 8);
		memcpy(mp + 0x48, &req_align, 8);
		st = kms_rm_alloc_sized(dev->h_client, NV_KMS_H_DEVICE, h_mem, 0x0040U,
					mp, sizeof(mp));
		if (st == 0) {
			struct nv_rs_modeset_vram_alloc qinfo;
			u64 vram_size = aligned_size;
			u64 vram_off = 0;
			u64 bar1_phys = 0;
			u64 bar1_cookie = 0;
			u64 revoke_epoch = READ_ONCE(dev->bar1_revoke_epoch);
			u32 pte_kind = req_pte_kind;
			bool bar1_ok = false;

			memcpy(&vram_size, mp + 0x40, 8);
			memcpy(&vram_off, mp + 0x50, 8);
			if (vram_size < aligned_size)
				vram_size = aligned_size;

			memset(&qinfo, 0, sizeof(qinfo));
			if (nv_rs_modeset_query_rm_mem(dev->h_client, h_mem, &qinfo) == 0 &&
			    qinfo.bar1_phys != 0) {
				bar1_phys = qinfo.bar1_phys;
				bar1_ok = true;
			} else if (nv_rs_modeset_vram_bar1_info(dev->gpu_id, vram_off,
								vram_size, &bar1_phys) == 0 &&
				   bar1_phys != 0) {
				bar1_ok = true;
			} else if (nv_rs_modeset_bar1_map(dev->gpu_id, vram_off, vram_size,
							  &bar1_phys, &bar1_cookie) == 0 &&
				   bar1_phys != 0 && bar1_cookie != 0) {
				bar1_ok = true;
			}

			if (!bar1_ok) {
				/* Non-ReBAR GPU (e.g. 256 MiB BAR1): allocation landed above BAR1
				 * or dynamic BAR1 window is full; free and fall through. */
				kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
			} else {
				entry->mem.handle_id = hid;
				entry->mem.size = vram_size;
				entry->mem.page_count = (u32)(vram_size >> PAGE_SHIFT);
				entry->mem.block_linear = block_linear;
				entry->mem.compressible = compressible;
				entry->mem.is_vidmem = 1;
				entry->mem.no_scanout = 0;
				entry->mem.vram_offset = vram_off;
				entry->mem.vram_token = 0;
				entry->mem.bar1_phys = bar1_phys;
				entry->mem.bar1_cookie = bar1_cookie;
				entry->mem.rm_mem_handle = h_mem;
				entry->mem.refcount = 1;

				{
					bool ctx_ok = false;

					if (dev->caps.window_channel_class < 0xc97eU &&
					    nv_rs_modeset_gsp_register_mem(
						    dev->gpu_id, dev->h_client, NV_KMS_H_DEVICE,
						    h_mem, 0x0040U, vram_off, vram_size,
						    pte_kind, 0) == 0 &&
					    nv_rs_modeset_gsp_alloc_ctxdma(
						    dev->gpu_id, dev->h_client, NV_KMS_H_DEVICE,
						    NV_KMS_H_SUBDEVICE, h_ctx, h_mem, 0, 0,
						    vram_size - 1) == 0) {
						bool bind_ok = true;

						if (dev->hw_channels_ready) {
							u32 h;

							if (nv_rs_modeset_gsp_bind_ctxdma(
								    dev->gpu_id, dev->h_client,
								    NV_KMS_H_CORE_CH, h_ctx) != 0)
								bind_ok = false;
							for (h = 0; h < NV_RS_KMS_MAX_HEADS && bind_ok; h++) {
								if (dev->win_ready[h] &&
								    nv_rs_modeset_gsp_bind_ctxdma(
									    dev->gpu_id,
									    dev->h_client,
									    NV_KMS_H_WIN_CH_BASE + h,
									    h_ctx) != 0)
									bind_ok = false;
							}
						}
						if (bind_ok) {
							entry->mem.rm_ctxdma_handle = h_ctx;
							ctx_ok = true;
						} else {
							kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_ctx);
						}
					}
					if (!ctx_ok && dev->caps.window_channel_class < 0xc97eU) {
						if (bar1_cookie)
							nv_rs_modeset_bar1_unmap(dev->gpu_id, bar1_cookie);
						kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
						kms_destroy_mem_entry_sync(entry);
						kfree(entry);
						return NULL;
					}
				}

				mutex_lock(&nv_rs_kms_lock);
				if (bar1_cookie && dev->bar1_revoke_epoch != revoke_epoch) {
					entry->mem.bar1_revoked = true;
					entry->mem.bar1_zap_done = true;
					entry->mem.bar1_cookie = 0;
					entry->mem.bar1_phys = 0;
					mutex_unlock(&nv_rs_kms_lock);
					nv_rs_modeset_bar1_unmap(dev->gpu_id, bar1_cookie);
					kms_free_memory_entry(dev, entry);
					return NULL;
				}
				list_add_tail(&entry->link, &dev->mem_list);
				mutex_unlock(&nv_rs_kms_lock);
				return &entry->mem;
			}
		}
	}

	if (dev->rm_open && dev->caps.bar1_phys != 0 && !(flags & 1U)) {
		struct nv_rs_modeset_vram_alloc va;

		memset(&va, 0, sizeof(va));
		if (nv_rs_modeset_vram_alloc(dev->gpu_id, aligned_size, 65536ULL,
					     1U | (block_linear ? 2U : 0U),
					     &va) == 0 && va.size >= aligned_size) {
			u64 hid = (u64)atomic64_inc_return(&nv_rs_kms_handle_gen);

			entry->mem.handle_id = hid;
			entry->mem.size = va.size;
			entry->mem.page_count = (u32)(va.size >> PAGE_SHIFT);
			entry->mem.block_linear = block_linear;
			entry->mem.compressible = compressible;
			entry->mem.is_vidmem = 1;
			entry->mem.no_scanout = 0;
			entry->mem.vram_offset = va.vram_offset;
			entry->mem.vram_token = va.token;
			entry->mem.bar1_phys = va.bar1_phys;
			entry->mem.refcount = 1;

			if (dev->rm_disp_ready && dev->h_client != 0) {
				u32 slot = (u32)(hid & 0xffffU);
				u32 h_mem = NV_KMS_H_FB_MEM_BASE + slot;
				u32 h_ctx = NV_KMS_H_FB_CTX_BASE + slot;
				bool ctx_ok = false;

				if (nv_rs_modeset_gsp_register_mem(
					    dev->gpu_id, dev->h_client, NV_KMS_H_DEVICE,
					    h_mem, 0x0040U, va.vram_offset, va.size,
					    va.pte_kind, 0) == 0) {
					entry->mem.rm_mem_handle = h_mem;
					if (dev->caps.window_channel_class < 0xc97eU &&
					    nv_rs_modeset_gsp_alloc_ctxdma(
						    dev->gpu_id, dev->h_client, NV_KMS_H_DEVICE,
						    NV_KMS_H_SUBDEVICE, h_ctx, h_mem, 0, 0,
						    va.size - 1) == 0) {
						bool bind_ok = true;

						if (dev->hw_channels_ready) {
							u32 h;

							if (nv_rs_modeset_gsp_bind_ctxdma(
								    dev->gpu_id, dev->h_client,
								    NV_KMS_H_CORE_CH, h_ctx) != 0)
								bind_ok = false;
							for (h = 0; h < NV_RS_KMS_MAX_HEADS && bind_ok; h++) {
								if (dev->win_ready[h] &&
								    nv_rs_modeset_gsp_bind_ctxdma(
									    dev->gpu_id,
									    dev->h_client,
									    NV_KMS_H_WIN_CH_BASE + h,
									    h_ctx) != 0)
									bind_ok = false;
							}
						}
						if (bind_ok) {
							entry->mem.rm_ctxdma_handle = h_ctx;
							ctx_ok = true;
						} else {
							kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_ctx);
						}
					}
				}
				if (!ctx_ok && dev->caps.window_channel_class < 0xc97eU) {
					if (entry->mem.rm_mem_handle)
						kms_rm_free(dev->h_client, NV_KMS_H_DEVICE,
							    entry->mem.rm_mem_handle);
					nv_rs_modeset_vram_free(dev->gpu_id, va.token);
					kms_destroy_mem_entry_sync(entry);
					kfree(entry);
					return NULL;
				}
			}

			mutex_lock(&nv_rs_kms_lock);
			list_add_tail(&entry->link, &dev->mem_list);
			mutex_unlock(&nv_rs_kms_lock);
			return &entry->mem;
		}
	}

	entry->mem.pages = kvcalloc(page_count, sizeof(struct page *), GFP_KERNEL);
	if (!entry->mem.pages) {
		kms_destroy_mem_entry_sync(entry);
		kfree(entry);
		return NULL;
	}

	for (i = 0; i < page_count; i++) {
		entry->mem.pages[i] = alloc_page(GFP_KERNEL | __GFP_ZERO);
		if (!entry->mem.pages[i]) {
			entry->mem.page_count = i;
			kms_free_memory_entry(dev, entry);
			return NULL;
		}
	}

	entry->mem.handle_id = (u64)atomic64_inc_return(&nv_rs_kms_handle_gen);
	entry->mem.size = aligned_size;
	entry->mem.page_count = page_count;
	entry->mem.block_linear = block_linear;
	entry->mem.compressible = compressible;
	entry->mem.no_scanout = (flags & 1U) ? 1 : 0;
	entry->mem.refcount = 1;

	/* Preserve RM-exportable ownership (`0x00003d05`) on an active RM display client even
	 * when dynamic BAR1 fell back to system pages. */
	if (dev->rm_disp_ready && dev->h_client != 0)
		(void)kms_attach_sysmem_rm_handle(dev, entry);

	mutex_lock(&nv_rs_kms_lock);
	list_add_tail(&entry->link, &dev->mem_list);
	mutex_unlock(&nv_rs_kms_lock);

	return &entry->mem;
}

static struct nv_rs_kms_memory *kms_import_memory(struct nv_rs_kms_device *dev,
						  u64 handle_id, u64 size)
{
	struct nv_rs_kms_mem_entry *entry;

	(void)size;
	if (!dev || handle_id == 0)
		return NULL;

	mutex_lock(&nv_rs_kms_lock);
	list_for_each_entry(entry, &dev->mem_list, link) {
		if (entry->exported && entry->export_token == handle_id) {
			entry->mem.refcount++;
			mutex_unlock(&nv_rs_kms_lock);
			return &entry->mem;
		}
	}
	mutex_unlock(&nv_rs_kms_lock);
	return NULL;
}

/* Exact 580.178.04 ImportMemory (`nv-modeset-kernel.o_binary`):
 * issues NV0000_CTRL_CMD_OS_UNIX_IMPORT_OBJECT_FROM_FD (0x00003d06, 20 bytes)
 * so the imported memory object owns a real RM handle in `dev->h_client` and can
 * later be re-exported via `0x00003d05` (`EXPORT_OBJECT_TO_FD`) or bound to display. */
static struct nv_rs_kms_memory *kms_import_memory_fd(struct nv_rs_kms_device *dev,
						     u32 fd, u64 size, u8 is_vidmem)
{
	struct nv_rs_kms_mem_entry *entry;
	u64 hid, aligned_size;
	u32 slot, h_mem, h_dev, type_rm, st;
	u8 p[20];

	if (!dev || !dev->h_client || size == 0)
		return NULL;

	aligned_size = PAGE_ALIGN(size);
	if (aligned_size == 0)
		return NULL;

	hid = (u64)atomic64_inc_return(&nv_rs_kms_handle_gen);
	slot = (u32)(hid & 0xffffU);
	h_mem = NV_KMS_H_FB_MEM_BASE + slot;
	h_dev = NV_KMS_H_DEVICE;
	type_rm = 1U;

	memset(p, 0, sizeof(p));
	memcpy(p + 0x00, &fd, 4);
	memcpy(p + 0x04, &type_rm, 4);
	memcpy(p + 0x08, &h_dev, 4);
	memcpy(p + 0x0c, &h_dev, 4);
	memcpy(p + 0x10, &h_mem, 4);
	st = kms_rm_control(dev->h_client, dev->h_client, 0x00003d06U, p, sizeof(p));
	if (st != 0)
		return NULL;

	entry = kzalloc(sizeof(*entry), GFP_KERNEL);
	if (!entry) {
		kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
		return NULL;
	}
	kms_init_mem_entry_sync(entry);
	entry->mem.handle_id = hid;
	entry->mem.size = aligned_size;
	entry->mem.page_count = (u32)(aligned_size >> PAGE_SHIFT);
	entry->mem.is_vidmem = is_vidmem ? 1 : 0;
	entry->mem.rm_mem_handle = h_mem;
	entry->mem.refcount = 1;

	/* Resolve imported VRAM backing & bind a host-side NV01_CONTEXT_DMA to the
	 * Core and Window display channels so compositor/Vulkan/EGL surfaces can scan out
	 * directly on Volta–Ada NvDisplay (CTX_DMA + offset) and Blackwell C9+ (64-bit PA). */
	{
		struct nv_rs_modeset_vram_alloc va;
		u64 bar1_cookie = 0;
		u64 revoke_epoch = READ_ONCE(dev->bar1_revoke_epoch);
		int q_rc;

		memset(&va, 0, sizeof(va));
		q_rc = nv_rs_modeset_query_rm_mem(dev->h_client, h_mem, &va);
		if (q_rc == 0) {
			u32 h_ctx = NV_KMS_H_FB_CTX_BASE + slot;

			/* RM's allocation size is authoritative: reject callers asking for a
			 * larger extent so GEM/BAR1 mmap cannot reach beyond the exported object. */
			if (va.size == 0 || aligned_size > va.size) {
				kms_destroy_mem_entry_sync(entry);
				kfree(entry);
				kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
				return NULL;
			}
			if (va.bar1_phys == 0) {
				u64 dyn_phys = 0;

				if (nv_rs_modeset_bar1_map(dev->gpu_id, va.vram_offset, va.size,
							   &dyn_phys, &bar1_cookie) == 0 &&
				    dyn_phys != 0 && bar1_cookie != 0) {
					va.bar1_phys = dyn_phys;
				} else {
					bar1_cookie = 0;
				}
			}
			entry->mem.is_vidmem = 1;
			entry->mem.vram_offset = va.vram_offset;
			entry->mem.bar1_phys = va.bar1_phys;
			entry->mem.bar1_cookie = bar1_cookie;
			entry->mem.block_linear = (va.pte_kind != 0) ? 1 : 0;
			entry->mem.size = va.size;
			entry->mem.page_count = (u32)(va.size >> PAGE_SHIFT);

			if (dev->rm_disp_ready &&
			    dev->caps.window_channel_class < 0xc97eU) {
				bool ctx_ok = false;

				if (nv_rs_modeset_gsp_alloc_ctxdma(
					    dev->gpu_id, dev->h_client, NV_KMS_H_DEVICE,
					    NV_KMS_H_SUBDEVICE, h_ctx, h_mem, 0, 0,
					    va.size - 1) == 0) {
					bool bind_ok = true;

					if (dev->hw_channels_ready) {
						u32 h;

						if (nv_rs_modeset_gsp_bind_ctxdma(
							    dev->gpu_id, dev->h_client,
							    NV_KMS_H_CORE_CH, h_ctx) != 0)
							bind_ok = false;
						for (h = 0; h < NV_RS_KMS_MAX_HEADS && bind_ok; h++) {
							if (dev->win_ready[h] &&
							    nv_rs_modeset_gsp_bind_ctxdma(
								    dev->gpu_id,
								    dev->h_client,
								    NV_KMS_H_WIN_CH_BASE + h,
								    h_ctx) != 0)
								bind_ok = false;
						}
					}
					if (bind_ok) {
						entry->mem.rm_ctxdma_handle = h_ctx;
						ctx_ok = true;
					} else {
						kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_ctx);
					}
				}
				/* On Volta–Ada (< C9), scanout requires a bound ContextDma;
				 * reject the import instead of publishing an unscannable FB. */
				if (!ctx_ok && dev->caps.window_channel_class < 0xc97eU) {
					if (bar1_cookie)
						nv_rs_modeset_bar1_unmap(dev->gpu_id, bar1_cookie);
					kms_destroy_mem_entry_sync(entry);
					kfree(entry);
					kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
					return NULL;
				}
			}
			if (bar1_cookie) {
				mutex_lock(&nv_rs_kms_lock);
				if (dev->bar1_revoke_epoch != revoke_epoch) {
					entry->mem.bar1_revoked = true;
					entry->mem.bar1_zap_done = true;
					entry->mem.bar1_cookie = 0;
					entry->mem.bar1_phys = 0;
					mutex_unlock(&nv_rs_kms_lock);
					nv_rs_modeset_bar1_unmap(dev->gpu_id, bar1_cookie);
					kms_free_memory_entry(dev, entry);
					return NULL;
				}
				list_add_tail(&entry->link, &dev->mem_list);
				mutex_unlock(&nv_rs_kms_lock);
				return &entry->mem;
			}
		} else if (q_rc == -ENODEV) {
			struct page **sys_pages = NULL;
			u32 sys_page_count = 0;
			u64 sys_size = 0;
			u64 sys_pin_token = 0;
			int sys_rc = nv_rs_modeset_acquire_rm_sysmem_pages(
				dev->h_client, h_mem, &sys_pages, &sys_page_count,
				&sys_size, &sys_pin_token);

			if (sys_rc == 0) {
				if (sys_size == 0 || aligned_size > sys_size) {
					u32 i;

					for (i = 0; i < sys_page_count; i++) {
						if (sys_pages[i])
							put_page(sys_pages[i]);
					}
					kvfree(sys_pages);
					nv_rs_rmapi_os_release_kms_pages(sys_pin_token);
					kms_destroy_mem_entry_sync(entry);
					kfree(entry);
					kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
					return NULL;
				}
				entry->mem.is_vidmem = 0;
				entry->mem.pages = sys_pages;
				entry->mem.page_count = sys_page_count;
				entry->mem.size = sys_size;
				entry->mem.sysmem_pin_token = sys_pin_token;
			} else if (sys_rc == -ENOMEM || sys_rc == -EBUSY) {
				kms_destroy_mem_entry_sync(entry);
				kfree(entry);
				kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_mem);
				return NULL;
			} else {
				entry->mem.is_vidmem = 0;
			}
		}
	}

	mutex_lock(&nv_rs_kms_lock);
	list_add_tail(&entry->link, &dev->mem_list);
	mutex_unlock(&nv_rs_kms_lock);
	return &entry->mem;
}

static int kms_export_memory(struct nv_rs_kms_device *dev,
			     struct nv_rs_kms_memory *mem, u64 *out_handle_id)
{
	struct nv_rs_kms_mem_entry *entry, *target = NULL;
	u64 token;

	if (!dev || !mem || !out_handle_id)
		return -EINVAL;

	mutex_lock(&nv_rs_kms_lock);
	list_for_each_entry(entry, &dev->mem_list, link) {
		if (&entry->mem == mem) {
			target = entry;
			break;
		}
	}
	if (!target) {
		mutex_unlock(&nv_rs_kms_lock);
		return -ENOENT;
	}
	if (!target->exported) {
		for (;;) {
			bool collision = false;

			token = get_random_u64();
			if (token == 0)
				continue;
			list_for_each_entry(entry, &dev->mem_list, link) {
				if (entry->exported && entry->export_token == token) {
					collision = true;
					break;
				}
			}
			if (!collision)
				break;
		}
		target->export_token = token;
		target->exported = true;
	}
	*out_handle_id = target->export_token;
	mutex_unlock(&nv_rs_kms_lock);
	return 0;
}

/* Exact 580.178.04 ExportMemory (`nv-modeset-kernel.o_binary`):
 * issues NV0000_CTRL_CMD_OS_UNIX_EXPORT_OBJECT_TO_FD (0x00003d05, 24 bytes). */
static int kms_export_memory_fd(struct nv_rs_kms_device *dev,
				struct nv_rs_kms_memory *mem, u32 fd)
{
	u8 p[24];
	u32 type_rm = 1U;
	u32 h_dev = NV_KMS_H_DEVICE;
	u32 st;

	if (!dev || !mem)
		return -EINVAL;
	if (!dev->h_client)
		return 0; /* Synthetic/guest mode without RM client. */
	if (!mem->rm_mem_handle)
		return -EINVAL; /* CPU-backed buffer has no RM memory handle to export via 0x3d05. */
	memset(p, 0, sizeof(p));
	memcpy(p + 0x00, &type_rm, 4);
	memcpy(p + 0x04, &h_dev, 4);
	memcpy(p + 0x08, &h_dev, 4);
	memcpy(p + 0x0c, &mem->rm_mem_handle, 4);
	memcpy(p + 0x10, &fd, 4);
	st = kms_rm_control(dev->h_client, dev->h_client, 0x00003d05U, p, sizeof(p));
	return (st == 0) ? 0 : -EINVAL;
}

/* Exact 580.178.04 GetSystemMemoryHandleFromSgt + ExportMemory + FreeMemory
 * (`nvkms-kapi.c:1939-2013`, `nvidia-drm-gem-dma-buf.c:168-249`):
 * wraps `sgt` in a temporary RM 0x0071 handle, binds it to RM export FD `fd`
 * via 0x00003d05, and frees the temporary handle (the export FD pin keeps the
 * DMA-BUF attachment alive until the FD and all imported RM handles close).
 * Always consumes `(release_priv, release_owner)` on both success and error. */
static int kms_export_dmabuf_sgt_fd(struct nv_rs_kms_device *dev,
				    const struct sg_table *sgt, u64 size, u32 fd,
				    void (*release_fn)(void *),
				    void *release_priv,
				    struct module *release_owner)
{
	u8 p[24];
	u64 hid;
	u32 slot, h_tmp, type_rm = 1U, h_dev = NV_KMS_H_DEVICE, st;
	int ret;

	if (!dev || !dev->h_client || !sgt || size == 0 || (size & (PAGE_SIZE - 1))) {
		ret = -EINVAL;
		goto err_release;
	}

	hid = (u64)atomic64_inc_return(&nv_rs_kms_handle_gen);
	slot = (u32)(hid & 0xffffU);
	h_tmp = NV_KMS_H_FB_MEM_BASE + slot;

	ret = nv_rs_rmapi_register_external_sgt(dev->h_client, NV_KMS_H_DEVICE,
						h_tmp, dev->gpu_id, sgt, size,
						release_fn, release_priv,
						release_owner);
	if (ret != 0)
		goto err_release;

	/* Ownership of `(release_priv, release_owner)` is now held by `h_tmp`. */
	memset(p, 0, sizeof(p));
	memcpy(p + 0x00, &type_rm, 4);
	memcpy(p + 0x04, &h_dev, 4);
	memcpy(p + 0x08, &h_dev, 4);
	memcpy(p + 0x0c, &h_tmp, 4);
	memcpy(p + 0x10, &fd, 4);
	st = kms_rm_control(dev->h_client, dev->h_client, 0x00003d05U, p, sizeof(p));

	/* Always drop the temporary handle to avoid circular refcounting:
	 * on success, the export FD holds the pin; on failure, freeing `h_tmp`
	 * releases the backing and schedules `release_fn(release_priv)`. */
	kms_rm_free(dev->h_client, NV_KMS_H_DEVICE, h_tmp);
	return (st == 0) ? 0 : -EINVAL;

err_release:
	if (release_fn)
		release_fn(release_priv);
	if (release_owner)
		module_put(release_owner);
	return ret;
}

static void kms_free_memory(struct nv_rs_kms_device *dev,
			    struct nv_rs_kms_memory *mem)
{
	struct nv_rs_kms_mem_entry *entry;

	if (!dev || !mem)
		return;

	entry = container_of(mem, struct nv_rs_kms_mem_entry, mem);
	mutex_lock(&nv_rs_kms_lock);
	if (entry->mem.refcount > 1) {
		entry->mem.refcount--;
		mutex_unlock(&nv_rs_kms_lock);
		return;
	}
	list_del(&entry->link);
	mutex_unlock(&nv_rs_kms_lock);
	kms_free_memory_entry(dev, entry);
}

/* ---- NvDisplay Core / Window / CursorImm hardware pushbuffer commit (REA 580.178.04) ---- */

/* Polls BAR0 GET (ch_ctrl + 0x04) to ensure `need_bytes` of pushbuffer space
 * are free ahead of `*put` (clean-room equivalent of `nvEvoMakeRoom`).
 * Returns false if hardware GET did not advance within the timeout window. */
static bool nvdisp_pb_make_room(void __iomem *ch_ctrl,
				struct nv_rs_modeset_dma_buf *pb,
				u32 *put, u32 need_bytes)
{
	u32 *ring = (u32 *)pb->cpu_va;
	u32 tries;
	bool ready = false;

	if (!ring || !ch_ctrl)
		return false;
	if (*put + need_bytes + 4U > NVDISP_PB_PUT_LIMIT) {
		/* Wait until GPU GET has crossed any prior wrap (get <= *put) AND cleared
		 * [0 .. need_bytes + 16] before writing JUMP_0 or mutating *put. */
		for (tries = 0; tries < 4000; tries++) {
			u32 get = readl(ch_ctrl + 0x004U);

			if (get != 0xffffffffU && get <= *put && get > need_bytes + 16U) {
				ready = true;
				break;
			}
			udelay(5);
		}
		if (!ready)
			return false;
		WRITE_ONCE(ring[*put >> 2], NVDISP_PB_JUMP_0);
		*put = 0;
		return true;
	}
	ready = false;
	for (tries = 0; tries < 4000; tries++) {
		u32 get = readl(ch_ctrl + 0x004U);

		if (get != 0xffffffffU &&
		    (get <= *put || (get - *put) > need_bytes + 16U)) {
			ready = true;
			break;
		}
		udelay(5);
	}
	return ready;
}

static inline void nvdisp_pb_push1(struct nv_rs_modeset_dma_buf *pb, u32 *put,
				   u32 method_byte_off, u32 data)
{
	u32 *ring = (u32 *)pb->cpu_va;

	if (!ring)
		return;
	if (*put + 8U > NVDISP_PB_PUT_LIMIT) {
		WRITE_ONCE(ring[*put >> 2], NVDISP_PB_JUMP_0);
		*put = 0;
	}
	WRITE_ONCE(ring[*put >> 2], (1U << 18) | (method_byte_off & 0xfffcU));
	*put += 4U;
	WRITE_ONCE(ring[*put >> 2], data);
	*put += 4U;
}

static inline void nvdisp_pb_kickoff(void __iomem *ch_ctrl, u32 put_byte_off)
{
	/* Flush DMA-coherent pushbuffer writes before ringing BAR0 PUT (byte offset). */
	wmb();
	writel(put_byte_off, ch_ctrl);
}

static bool nvdisp_pb_wait_idle(void __iomem *ch_ctrl, u32 target_put)
{
	u32 tries;

	if (!ch_ctrl)
		return true;
	for (tries = 0; tries < 200U; tries++) {
		if (readl(ch_ctrl + 4U) == target_put)
			return true;
		usleep_range(200, 500);
	}
	return false;
}

static u32 kms_sor_protocol_for_conn(u32 conn_type)
{
	switch (conn_type) {
	case NV_RS_KMS_CONN_HDMI:
	case NV_RS_KMS_CONN_DVI:
		return NVDISP_SOR_PROTO_SINGLE_TMDS_A;
	case NV_RS_KMS_CONN_DP:
	case NV_RS_KMS_CONN_EDP:
	default:
		return NVDISP_SOR_PROTO_DP_A;
	}
}

/* Issues NV0073_CTRL_CMD_DFP_ASSIGN_SOR (0x00731152, 80 bytes, REA nvAssignSOREvo &
 * RefreshSORAssignments) so GSP-RM assigns the SOR crossbar for `dpy_id`, and returns
 * the assigned primary SOR index from `sorAssignList[4]` at +0x28 (stride 8:
 * `{ u32 displayMask, u32 sorType }`, sorType 1=primary / 2=secondary), or `fallback`. */
static u32 kms_assign_sor_gsp(struct nv_rs_kms_device *dev, u32 dpy_id, u32 fallback)
{
	u8 params[80];
	u32 st, sor;

	if (!dev || !dev->h_client || dpy_id == 0)
		return fallback;
	memset(params, 0, sizeof(params));
	/* +0x00 subDeviceInstance = 0, +0x04 displayId = dpy_id, +0x08 sorExcludeMask = 0 */
	memcpy(params + 4, &dpy_id, sizeof(dpy_id));
	st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			    NV0073_CMD_DFP_ASSIGN_SOR, params, sizeof(params));
	if (st != 0)
		return fallback;
	for (sor = 0; sor < 4U; sor++) {
		u32 dpy_mask = 0, sor_type = 0;

		memcpy(&dpy_mask, params + 0x28 + sor * 8U, sizeof(dpy_mask));
		memcpy(&sor_type, params + 0x2c + sor * 8U, sizeof(sor_type));
		if ((dpy_mask & dpy_id) == dpy_id && (sor_type == 1U || sor_type == 2U))
			return sor;
	}
	return fallback;
}

/* Issues NV0073_CTRL_CMD_SPECIFIC_SET_HDMI_ENABLE (0x00730273, 12 bytes, REA
 * nvDpyUpdateHdmiPreModesetEvo) before Core modeset kickoff on HDMI connectors. */
static void kms_enable_hdmi_gsp(struct nv_rs_kms_device *dev, u32 dpy_id, bool enable)
{
	u8 params[12];

	if (!dev || !dev->h_client || dpy_id == 0)
		return;
	memset(params, 0, sizeof(params));
	/* +0x00 u8 subDeviceInstance = 0, +0x04 u32 displayId, +0x08 u8 enable */
	memcpy(params + 4, &dpy_id, sizeof(dpy_id));
	params[8] = enable ? 1U : 0U;
	(void)kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			     NV0073_CMD_SPECIFIC_SET_HDMI_ENABLE, params, sizeof(params));
}

/* Issues NV0073_CTRL_CMD_SPECIFIC_OR_GET_INFO (0x0073028b, 56 bytes, REA _nv003197kms)
 * to discover the board-wired SOR sublink protocol (SINGLE_TMDS_A/B, DUAL_TMDS, DP_A/B).
 * Promotes HDMI whose effective TMDS character clock (`pclk * bpc / 8`) exceeds 600 MHz
 * to SOR_PROTOCOL_HDMI_FRL (0xc). */
static u32 kms_query_or_protocol_gsp(struct nv_rs_kms_device *dev, u32 dpy_id,
				     u32 conn_type, u64 tmds_hz)
{
	u8 params[56];
	u32 proto = kms_sor_protocol_for_conn(conn_type);

	if (conn_type == NV_RS_KMS_CONN_HDMI && tmds_hz > 600000000ULL)
		return NVDISP_SOR_PROTO_HDMI_FRL;

	if (!dev || !dev->h_client || dpy_id == 0)
		return proto;

	memset(params, 0, sizeof(params));
	memcpy(params + 0x04, &dpy_id, sizeof(dpy_id));
	if (kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			   NV0073_CMD_SPECIFIC_OR_GET_INFO, params, sizeof(params)) == 0) {
		u32 or_type = 0, or_proto = 0;

		memcpy(&or_type, params + 0x0c, sizeof(or_type));
		memcpy(&or_proto, params + 0x10, sizeof(or_proto));
		if (or_type == 2U) { /* SOR */
			switch (or_proto) {
			case NVDISP_SOR_PROTO_SINGLE_TMDS_A:
			case NVDISP_SOR_PROTO_SINGLE_TMDS_B:
			case NVDISP_SOR_PROTO_DUAL_TMDS:
			case NVDISP_SOR_PROTO_DP_A:
			case NVDISP_SOR_PROTO_DP_B:
				proto = or_proto;
				break;
			default:
				break;
			}
		}
	}
	return proto;
}

/* Issues NV0073_CTRL_CMD_SPECIFIC_SET_HDMI_FRL_CONFIG (0x0073029a, 16 bytes)
 * to train an HDMI 2.1 FRL link for >600 MHz effective TMDS clocks (4K@120/144Hz, 10bpc, 8K).
 * Returns true if FRL training succeeded. */
static bool kms_train_hdmi_frl_gsp(struct nv_rs_kms_device *dev, u32 dpy_id, u64 eff_pclk_hz)
{
	u8 params[16];
	u32 frl_rate;

	if (!dev || !dev->h_client || dpy_id == 0)
		return false;
	/* Effective 24bpp-equivalent pixel clock (`pclk * bpc / 8`) vs 4-lane FRL usable rate:
	 * 4L@6G (~21.3G) ~880M, 4L@8G (~28.4G) ~1180M, 4L@10G (~35.5G) ~1480M, 4L@12G (~42.6G). */
	if (eff_pclk_hz > 1480000000ULL)
		frl_rate = 6U; /* 4 lanes @ 12 Gbps (48G) */
	else if (eff_pclk_hz > 1180000000ULL)
		frl_rate = 5U; /* 4 lanes @ 10 Gbps (40G) */
	else if (eff_pclk_hz > 880000000ULL)
		frl_rate = 4U; /* 4 lanes @ 8 Gbps (32G) */
	else
		frl_rate = 3U; /* 4 lanes @ 6 Gbps (24G) */
	memset(params, 0, sizeof(params));
	memcpy(params + 0x04, &dpy_id, sizeof(dpy_id));
	memcpy(params + 0x08, &frl_rate, sizeof(frl_rate));
	return kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			      NV0073_CMD_SPECIFIC_SET_HDMI_FRL_CFG,
			      params, sizeof(params)) == 0;
}

/* Issues NV5070_CTRL_CMD_SET_SOR_FLUSH_MODE (0x50700457, 20 bytes, ctrl5070or.h)
 * around DisplayPort link training. Exiting flush mode MUST set bImmediate=1 (+0x09)
 * because RM does not support exit flush in LoadV mode. */
static bool kms_set_sor_flush_mode_gsp(struct nv_rs_kms_device *dev, u32 sor,
				       u32 head, bool enable)
{
	u8 params[20];
	u32 head_mask = (head < NV_RS_KMS_MAX_HEADS) ? (1U << head) : 0U;

	if (!dev || !dev->h_client)
		return false;
	memset(params, 0, sizeof(params));
	memcpy(params + 0x04, &sor, sizeof(sor));
	params[0x08] = enable ? 1U : 0U;
	params[0x09] = enable ? 0U : 1U; /* bImmediate=1 required on flush exit */
	memcpy(params + 0x0c, &head_mask, sizeof(head_mask));
	return kms_rm_control(dev->h_client, NV_KMS_H_NVDISPLAY,
			      NV5070_CMD_SET_SOR_FLUSH_MODE, params, sizeof(params)) == 0;
}

/* Issues 4-stage NV0073_CTRL_CMD_DP2X_LINK_TRAINING_CTRL (0x00731383, 24 bytes) for
 * Blackwell RTX 50 DP 2.1 UHBR10 / UHBR13.5 / UHBR20 (128b/132b channel coding).
 * Tries each GPU-supported UHBR rate that carries req_mbps in ascending order so a
 * sink lacking an intermediate rate (e.g. UHBR13.5) cleanly falls through to a higher
 * mutually supported rate (e.g. UHBR20). Checks both RM control status and the reply
 * `err` field (+0x14) after every stage. Returns true only when SOR flush entry, all
 * four training stages for a candidate rate, and SOR flush exit succeed. */
static bool kms_train_dp2x_uhbr_gsp(struct nv_rs_kms_device *dev, u32 dpy_id,
				    u32 sor, u32 head, u64 req_mbps, u32 uhbr_mask)
{
	static const struct {
		u32 mask_bit;
		u32 bw_code;
		u64 max_mbps;
	} uhbr_rates[3] = {
		{ 0x1U, 0x0aU, 38680ULL }, /* UHBR10.0 (~38680 Mbps usable, 4 lanes) */
		{ 0x2U, 0x0bU, 52220ULL }, /* UHBR13.5 (~52220 Mbps usable, 4 lanes) */
		{ 0x4U, 0x0cU, 77370ULL }, /* UHBR20.0 (~77370 Mbps usable, 4 lanes) */
	};
	static const u32 stages[4] = {
		0x00000003U, /* SETTING_TRUE | SET_PRE_LT  (1 << 1) */
		0x00000005U, /* SETTING_TRUE | SET_CHNL_EQ (2 << 1) */
		0x00000007U, /* SETTING_TRUE | SET_CDS     (3 << 1) */
		0x00000009U, /* SETTING_TRUE | SET_POST_LT (4 << 1) */
	};
	bool has_candidate = false;
	bool trained = false;
	bool flush_ok;
	u32 c, i;

	for (c = 0; c < ARRAY_SIZE(uhbr_rates); c++) {
		if ((uhbr_mask & uhbr_rates[c].mask_bit) &&
		    req_mbps <= uhbr_rates[c].max_mbps) {
			has_candidate = true;
			break;
		}
	}
	if (!has_candidate)
		return false;

	if (!kms_set_sor_flush_mode_gsp(dev, sor, head, true))
		return false;

	for (c = 0; c < ARRAY_SIZE(uhbr_rates); c++) {
		u32 data;
		bool stage_ok = true;

		if (!(uhbr_mask & uhbr_rates[c].mask_bit) ||
		    req_mbps > uhbr_rates[c].max_mbps)
			continue;

		data = ((uhbr_rates[c].bw_code & 0xfU) << 4) | 4U; /* 4 lanes */
		for (i = 0; i < ARRAY_SIZE(stages); i++) {
			u8 params[24];
			u32 cmd = stages[i];
			u32 st, err = 0;

			memset(params, 0, sizeof(params));
			memcpy(params + 0x04, &dpy_id, sizeof(dpy_id));
			memcpy(params + 0x08, &cmd, sizeof(cmd));
			memcpy(params + 0x0c, &data, sizeof(data));
			st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
					    NV0073_CMD_DP2X_LINK_TRAINING_CTRL,
					    params, sizeof(params));
			memcpy(&err, params + 0x14, sizeof(err));
			if (st != 0 || err != 0) {
				stage_ok = false;
				break;
			}
		}
		if (stage_ok) {
			trained = true;
			break;
		}
	}

	flush_ok = kms_set_sor_flush_mode_gsp(dev, sor, head, false);
	return trained && flush_ok;
}

static inline u32 kms_dp_get_caps_param_size(const struct nv_rs_kms_device *dev)
{
	return (dev && (dev->caps.rm_abi_flags & NV_RS_KMS_ABI_FLAG_GMC)) ?
		NV0073_DP_GET_CAPS_SIZE_620 : NV0073_DP_GET_CAPS_SIZE_580;
}

static inline u32 kms_system_get_active_param_size(const struct nv_rs_kms_device *dev)
{
	return (dev && (dev->caps.rm_abi_flags & NV_RS_KMS_ABI_FLAG_GMC)) ?
		NV0073_SYSTEM_GET_ACTIVE_SIZE_620 : NV0073_SYSTEM_GET_ACTIVE_SIZE_580;
}

/* Issues NV0073_CTRL_CMD_DP_CTRL (0x00731343, 28 bytes, REA _nv000100kms / DPSerializerLinkTrain)
 * with NV5070_CTRL_CMD_SET_SOR_FLUSH_MODE bracketing, DP 2.1 UHBR10/13.5/20 (0x00731383) on
 * Blackwell+ when stream bitrate exceeds 4-lane HBR3 (25920 Mbps), DP 1.4a rate selection
 * accounting for programmed output bpc via DP_GET_CAPS (0x00731369, 60 B on R580 / 64 B on
 * GMCAPI/R620+), and FALLBACK_CONFIG retry (0x4000). Returns true only when link training and
 * SOR flush exit succeed. */
static bool kms_train_dp_link_gsp(struct nv_rs_kms_device *dev, u32 dpy_id,
				  u32 sor, u32 head, u64 pclk_hz, bool is_10bpc)
{
	u8 caps[NV0073_DP_GET_CAPS_SIZE_620];
	u32 caps_size = kms_dp_get_caps_param_size(dev);
	u8 params[28];
	/* SET_LANE_COUNT_ENABLE | SET_LINK_BW_ENABLE | SET_ENHANCED_FRAMING (0x83). */
	u32 cmd = 0x00000083U;
	u32 max_bw = 0x1eU; /* Allow HBR3 (8.1G) on DP 1.4a GPUs (Ada/Ampere/Turing/Blackwell). */
	u32 dp_vers = 0U, uhbr_mask = 0U;
	u64 req_mbps;
	u32 link_bw;
	u32 data;
	u32 st;
	bool flush_entered, flush_ok = true;

	if (!dev || !dev->h_client || dpy_id == 0)
		return false;

	memset(caps, 0, sizeof(caps));
	memcpy(caps + 0x04, &sor, sizeof(sor));
	if (kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			   NV0073_CMD_DP_GET_CAPS, caps, caps_size) == 0) {
		u32 cap_rate = 0;

		/* NV0073_CTRL_CMD_DP_GET_CAPS (+0x08) returns maxLinkRate as enum 1..4
		 * (1=RBR 1.62G, 2=HBR 2.7G, 3=HBR2 5.4G, 4=HBR3 8.1G; REA _nv001208kms). */
		memcpy(&cap_rate, caps + 0x08, sizeof(cap_rate));
		memcpy(&dp_vers, caps + 0x0c, sizeof(dp_vers));
		memcpy(&uhbr_mask, caps + 0x10, sizeof(uhbr_mask));
		switch (cap_rate & 0x7U) {
		case 1U:
			max_bw = 0x06U;
			break;
		case 2U:
			max_bw = 0x0aU;
			break;
		case 3U:
			max_bw = 0x14U;
			break;
		case 4U:
			max_bw = 0x1eU;
			break;
		default:
			break;
		}
	}

	/* Required stream bitrate (Mbps) = pclk_hz * (3 * bpc) / 1e6; compare against
	 * 4-lane 8b/10b usable capacities: RBR 5184, HBR 8640, HBR2 17280, HBR3 25920 Mbps,
	 * or 4-lane 128b/132b DP 2.1 UHBR10/13.5/20 on Blackwell+ when > 25920 Mbps. */
	req_mbps = div_u64(pclk_hz * (is_10bpc ? 30ULL : 24ULL) + 999999ULL, 1000000ULL);
	if (req_mbps > 25920ULL && (dp_vers & 0x4U) && uhbr_mask != 0U) {
		if (kms_train_dp2x_uhbr_gsp(dev, dpy_id, sor, head, req_mbps, uhbr_mask))
			return true;
	}

	if (req_mbps <= 5184ULL)
		link_bw = 0x06U; /* RBR (1.62 Gbps) */
	else if (req_mbps <= 8640ULL)
		link_bw = 0x0aU; /* HBR (2.7 Gbps) */
	else if (req_mbps <= 17280ULL)
		link_bw = 0x14U; /* HBR2 (5.4 Gbps) */
	else if (req_mbps <= 25920ULL)
		link_bw = 0x1eU; /* HBR3 (8.1 Gbps) */
	else
		return false; /* Exceeds 4-lane HBR3 and DP 2.1 UHBR did not succeed */
	if (link_bw > max_bw)
		return false;

	data = (link_bw << 8) | 4U; /* 4 lanes */

	flush_entered = kms_set_sor_flush_mode_gsp(dev, sor, head, true);

	memset(params, 0, sizeof(params));
	memcpy(params + 0x04, &dpy_id, sizeof(dpy_id));
	memcpy(params + 0x08, &cmd, sizeof(cmd));
	memcpy(params + 0x0c, &data, sizeof(data));
	st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			    NV0073_CMD_DP_CTRL, params, sizeof(params));
	if (st != 0) {
		/* Stock ctrl0073dp.h: NV0073_CTRL_DP_CMD_FALLBACK_CONFIG_TRUE is bit 14 (0x4000). */
		cmd |= 0x00004000U;
		memset(params, 0, sizeof(params));
		memcpy(params + 0x04, &dpy_id, sizeof(dpy_id));
		memcpy(params + 0x08, &cmd, sizeof(cmd));
		memcpy(params + 0x0c, &data, sizeof(data));
		st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
				    NV0073_CMD_DP_CTRL, params, sizeof(params));
	}

	if (flush_entered)
		flush_ok = kms_set_sor_flush_mode_gsp(dev, sor, head, false);
	return (st == 0) && flush_ok;
}

/* Issues NV0073_CTRL_CMD_SPECIFIC_SET_MONITOR_POWER (0x00730295, 20 bytes, REA
 * nvRmSetDpmsEvo) to turn monitor power on/off cleanly on modeset/DPMS transitions. */
static int kms_set_monitor_power_gsp(struct nv_rs_kms_device *dev, u32 dpy_id, bool on)
{
	u8 params[20];
	u32 pwr = on ? 1U : 0U;
	u32 st;

	if (!dev || !dev->h_client || dpy_id == 0)
		return -ENODEV;
	memset(params, 0, sizeof(params));
	memcpy(params + 4, &dpy_id, sizeof(dpy_id));
	memcpy(params + 8, &pwr, sizeof(pwr));
	st = kms_rm_control(dev->h_client, NV_KMS_H_DISP_COMMON,
			    NV0073_CMD_SPECIFIC_SET_MONITOR_POWER, params, sizeof(params));
	return st == 0 ? 0 : -EIO;
}

static u32 nvdisp_cursor_size_code(u32 w)
{
	if (w <= 32U)
		return 0U; /* 32x32 */
	if (w <= 64U)
		return 1U; /* 64x64 */
	if (w <= 128U)
		return 2U; /* 128x128 */
	return 3U;         /* 256x256 */
}

static bool nvdisp_fourcc_is_10bpc(u32 fourcc)
{
	switch (fourcc) {
	case NV_DRM_FMT_ABGR2101010:
	case NV_DRM_FMT_XBGR2101010:
	case NV_DRM_FMT_ABGR16161616F:
	case NV_DRM_FMT_XBGR16161616F:
		return true;
	default:
		return false;
	}
}

static u32 nvdisp_fourcc_to_hw_fmt(u32 win_class, u32 fourcc)
{
	switch (fourcc) {
	case NV_DRM_FMT_RGB565:
		return 0xe8U;
	case NV_DRM_FMT_ARGB8888:
		return 0xcfU;
	case NV_DRM_FMT_XRGB8888:
		return 0xe6U;
	case NV_DRM_FMT_ABGR8888:
		return 0xd5U;
	case NV_DRM_FMT_XBGR8888:
		return 0xf9U;
	case NV_DRM_FMT_ABGR2101010:
		return 0xd1U;
	case NV_DRM_FMT_XBGR2101010:
		return (win_class == 0xc37eU) ? 0x22U : 0xd1U;
	case NV_DRM_FMT_ABGR16161616F:
	case NV_DRM_FMT_XBGR16161616F:
		return 0xcaU;
	default:
		return 0xe6U; /* X8R8G8B8 */
	}
}

static u32 nvdisp_cursor_ctrl_disabled(const struct nv_rs_kms_device *dev)
{
	/* C67D/C77D+ still validate FORMAT with ENABLE clear. */
	return dev->caps.core_channel_class >= 0xc67dU ? 0xcfU : 0U;
}

static void kms_hw_push_cursor_core(struct nv_rs_kms_device *dev, u32 hbase,
				    const struct nv_rs_kms_head_commit *commit)
{
	bool cur_valid = false;

	if (commit->cursor_mem && commit->cursor_w > 0) {
		u32 sz_code = nvdisp_cursor_size_code(commit->cursor_w);
		/* ENABLE=1 (bit 31) | SIZE (sz_code << 8, bits 9:8) | FORMAT=A8R8G8B8 (0xcf, bits 7:0). */
		u32 cur_ctrl_val = 0x800000cfU | ((sz_code & 0x3U) << 8);

		if (dev->caps.core_channel_class >= 0xc97dU) {
			/* Blackwell C9/CA: only enable HW cursor when backed by a real VRAM
			 * offset (never program VRAM address 0x0 for non-vidmem buffers). */
			if (commit->cursor_mem->is_vidmem && commit->cursor_mem->vram_offset != 0ULL) {
				u64 caddr = commit->cursor_mem->vram_offset;
				u32 clo = ((u32)(caddr & ~0xfULL)) | 0x5U; /* VIDMEM | VALID */

				nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
						hbase + NVDISP_HEAD_SET_CUR_ADDR_HI,
						(u32)(caddr >> 32));
				nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
						hbase + NVDISP_HEAD_SET_CUR_ADDR_LO, clo);
				cur_valid = true;
			}
		} else if (commit->cursor_mem->rm_ctxdma_handle != 0) {
			u32 hctx = commit->cursor_mem->rm_ctxdma_handle;

			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTX_CURSOR0, hctx);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTX_CURSOR1, hctx);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_OFF_CURSOR0, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_OFF_CURSOR1, 0U);
			cur_valid = true;
		}
		if (cur_valid) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_STORAGE_CURSOR, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTRL_CURSOR, cur_ctrl_val);
			/* Premultiplied alpha cursor blend (EvoSetCursorImageC3):
			 * K1=255 | CURSOR_COLOR_FACTOR=K1 (2<<8) |
			 * VIEWPORT_COLOR_FACTOR=NEG_K1_TIMES_SRC (7<<12) | MODE=BLEND (0). */
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTRL_CURSOR_COMP, 0x000072ffU);
		}
	}
	if (!cur_valid) {
		if (dev->caps.core_channel_class < 0xc97dU) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTX_CURSOR0, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CTX_CURSOR1, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_OFF_CURSOR0, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_OFF_CURSOR1, 0U);
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_CTRL_CURSOR,
				nvdisp_cursor_ctrl_disabled(dev));
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_CTRL_CURSOR_COMP, 0x000072ffU);
	}
}

static int kms_hw_commit_head(struct nv_rs_kms_device *dev,
			      const struct nv_rs_kms_head_commit *commit)
{
	u32 head = commit->head;
	u32 head_stride = (dev->caps.core_channel_class >= 0xc97dU) ? 0x800U : 0x400U;
	u32 hbase = NVDISP_CORE_HEAD_BASE + head * head_stride;
	u32 win = head;
	void __iomem *core_ctrl = dev->disp_bar0;
	void __iomem *win_ctrl = dev->disp_bar0 + 0x10000U + win * NV_UDISP_CHANNEL_STRIDE;
	struct nv_rs_kms_head_state *hs;
	u64 cur_handle_id;
	bool needs_modeset, cursor_changed, will_flip;

	if (dev->rm_disp_ready && !dev->connector_probe_ok && !dev->has_physical_connectors)
		return -EIO;
	if (!dev->hw_channels_ready || !dev->disp_bar0 || !dev->has_physical_connectors)
		return 0;
	if (head >= NV_RS_KMS_MAX_HEADS || !dev->core_pb.cpu_va)
		return 0;

	hs = &dev->heads[head];

	if (!commit->enable) {
		u32 prev_dpy = hs->hw_dpy_id;
		bool idle_ok;

		if (!nvdisp_pb_make_room(core_ctrl, &dev->core_pb, &dev->core_put, 48U))
			return -EBUSY;
		/* Detach window from head and issue Core UPDATE. */
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_WIN_SET_CTRL_BASE + win * 0x80U, 0x0fU);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_CTRL_CURSOR,
				nvdisp_cursor_ctrl_disabled(dev));
		if (hs->crc_notifier_ready) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CRC_CONTROL, 0U);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CONTEXT_DMA_CRC, 0U);
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_DISPLAY_ID0, 0U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_UPDATE, 0U);
		nvdisp_pb_kickoff(core_ctrl, dev->core_put);
		/* Ensure the window detach + Core UPDATE completes before disable returns
		 * so DRM does not signal completion while scanout is still active. */
		idle_ok = nvdisp_pb_wait_idle(core_ctrl, dev->core_put);
		if (prev_dpy != 0)
			kms_set_monitor_power_gsp(dev, prev_dpy, false);
		hs->hw_active = false;
		hs->hw_dpy_id = 0;
		hs->hw_cursor_handle_id = 0;
		hs->hw_cursor_w = 0;
		hs->hw_fb_format = 0;
		memset(&hs->hw_mode, 0, sizeof(hs->hw_mode));
		return idle_ok ? 0 : -EBUSY;
	}

	cur_handle_id = commit->cursor_mem ? commit->cursor_mem->handle_id : 0ULL;
	needs_modeset = !hs->hw_active ||
			hs->hw_dpy_id != commit->dpy_id ||
			memcmp(&hs->hw_mode, &commit->mode, sizeof(hs->hw_mode)) != 0 ||
			(nvdisp_fourcc_is_10bpc(commit->fb_format) !=
			 nvdisp_fourcc_is_10bpc(hs->hw_fb_format));
	cursor_changed = (hs->hw_cursor_handle_id != cur_handle_id) ||
			 (hs->hw_cursor_w != commit->cursor_w);
	will_flip = dev->win_ready[head] && dev->win_pb[head].cpu_va &&
		    (commit->primary_mem || commit->primary_dma_addr != 0) &&
		    commit->fb_width > 0 && commit->fb_height > 0;

	/* Reserve Window pushbuffer space up front so Core modeset/cursor submission is never
	 * split from a Window flip that times out with -EBUSY. */
	if (will_flip &&
	    !nvdisp_pb_make_room(win_ctrl, &dev->win_pb[head], &dev->win_put[head], 128U))
		return -EBUSY;

	/* 1. Full Core modeset (ONLY on off->on, mode change, connector change, or bpc change).
	 * Programming Core FIRST guarantees window ownership, format/usage bounds, SOR crossbar,
	 * and DP/HDMI link training are active before the first Window channel flip. */
	if (needs_modeset && commit->mode.hdisplay > 0 && commit->mode.vdisplay > 0) {
		const struct nv_rs_kms_mode_timings *m = &commit->mode;
		bool is_c67d_plus = dev->caps.core_channel_class >= 0xc67dU;
		bool is_10bpc = nvdisp_fourcc_is_10bpc(commit->fb_format);
		u64 pclk_hz = (u64)m->pixel_clock_khz * 1000ULL;
		u32 pclk_lo = (u32)(pclk_hz & 0x7fffffffULL);
		u32 pclk_hi = (u32)((pclk_hz >> 31) & 0xfULL);
		u64 tmds_hz = is_10bpc ? div_u64(pclk_hz * 5ULL, 4U) : pclk_hz;
		u32 sync_w = (m->hsync_end > m->hsync_start) ?
			     (m->hsync_end - m->hsync_start) : 1U;
		u32 sync_h = (m->vsync_end > m->vsync_start) ?
			     (m->vsync_end - m->vsync_start) : 1U;
		u32 h_blank_end = (m->htotal > m->hsync_start) ?
				  (m->htotal - m->hsync_start) : sync_w;
		u32 v_blank_end = (m->vtotal > m->vsync_start) ?
				  (m->vtotal - m->vsync_start) : sync_h;
		u32 h_blank_start = h_blank_end + m->hdisplay;
		u32 v_blank_start = v_blank_end + m->vdisplay;
		u32 min_idle_lead = v_blank_end;
		u32 min_idle_trail = (m->vtotal > v_blank_start) ?
				     (m->vtotal - v_blank_start) : 0U;
		u32 vp = ((m->vdisplay & 0x7fffU) << 16) | (m->hdisplay & 0x7fffU);
		u32 max_sors = dev->caps.max_sors ? dev->caps.max_sors : 4U;
		u32 fallback_sor = (commit->sor_index < max_sors) ? commit->sor_index : (head % max_sors);
		u32 sor = kms_assign_sor_gsp(dev, commit->dpy_id, fallback_sor);
		u32 sor_proto;
		bool link_ok = true;
		/* NVC57D/NVC67D/NVC77D/NVC97D/NVCA7D_HEAD_SET_CONTROL_OUTPUT_RESOURCE:
		 * bits [1:0]=COMPLETE_RASTER (1), bit 2=NHSYNC, bit 3=NVSYNC,
		 * bits [7:4]=PIXEL_DEPTH (4=BPP_24_444 8bpc, 5=BPP_30_444 10bpc),
		 * bits [31:26]=EXT_PACKET_WIN_NONE (0x3f on C57D+; 0 selects WIN0 and faults). */
		u32 ctrl_or = 0x00000001U |
			      (is_10bpc ? 0x50U : 0x40U) |
			      ((m->flags & (1U << 1)) ? (1U << 2) : 0U) |
			      ((m->flags & (1U << 3)) ? (1U << 3) : 0U) |
			      ((dev->caps.core_channel_class >= 0xc57dU) ? (0x3fU << 26) : 0U);

		if (sor >= max_sors)
			sor = fallback_sor;
		sor_proto = kms_query_or_protocol_gsp(dev, commit->dpy_id,
						      commit->connector_type, tmds_hz);
		if (commit->connector_type == NV_RS_KMS_CONN_HDMI) {
			kms_enable_hdmi_gsp(dev, commit->dpy_id, true);
			if (sor_proto == NVDISP_SOR_PROTO_HDMI_FRL &&
			    !kms_train_hdmi_frl_gsp(dev, commit->dpy_id, tmds_hz))
				link_ok = false;
		} else if ((commit->connector_type == NV_RS_KMS_CONN_DP ||
			    commit->connector_type == NV_RS_KMS_CONN_EDP) &&
			   (sor_proto == NVDISP_SOR_PROTO_DP_A || sor_proto == NVDISP_SOR_PROTO_DP_B)) {
			/* A passive dual-mode adapter carries TMDS over the physical DP port. */
			link_ok = kms_train_dp_link_gsp(dev, commit->dpy_id, sor, head,
							pclk_hz, is_10bpc);
		}
		if (!link_ok) {
			/* Keep hw_active = false so the next commit retries full modeset + link training. */
			hs->hw_active = false;
			return -EIO;
		}
		kms_set_monitor_power_gsp(dev, commit->dpy_id, true);

		if (!nvdisp_pb_make_room(core_ctrl, &dev->core_pb, &dev->core_put, 320U)) {
			hs->hw_active = false;
			return -EBUSY;
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_WIN_SET_CTRL_BASE + win * 0x80U, head & 0xfU);
		/* The primary plane advertises packed RGB at 2, 4 and 8 bytes per pixel. */
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_WIN_SET_CTRL_BASE + NVDISP_CORE_WIN_FMT_BOUNDS_OFF +
				win * 0x80U, is_c67d_plus ? 0x0eU : 0x0003ffffU);
		if (dev->caps.core_channel_class >= 0xc57dU) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					NVDISP_CORE_WIN_SET_CTRL_BASE + NVDISP_CORE_WIN_MAX_SCALE_OFF +
					win * 0x80U, NVDISP_SCALE_FACTOR_1X_XY);
		}
		/* C67D/C77D+ unscaled viewport: allow ILUT/TMO LUT and two input taps.
		 * At unity scale nvGetMaxPixelsFetchedPerLine is width + 14 + 8. */
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_WIN_SET_CTRL_BASE + NVDISP_CORE_WIN_USAGE_BOUNDS_OFF +
				win * 0x80U, is_c67d_plus ? 0x10110000U | ((m->hdisplay + 22U) & 0x7fffU)
							  : 0x00120000U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_SOR_SET_CTRL_BASE + sor * 0x20U,
				((sor_proto & 0xfU) << 8) | (1U << head));
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_CONTROL_OR, ctrl_or);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_CONTROL, 0U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_OUTPUT_SCALER, 0x00000011U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_PCLK_CFG, 0U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_DISPLAY_ID0, commit->dpy_id);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_PCLK_FREQ, pclk_lo);
		if (dev->caps.core_channel_class >= 0xc97dU) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_PCLK_FREQ_HI, pclk_hi);
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_PCLK_MAX, pclk_lo);
		if (dev->caps.core_channel_class >= 0xc97dU) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_PCLK_MAX_HI, pclk_hi);
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_MAX_OUT_SCALE, NVDISP_SCALE_FACTOR_1X_XY);
		/* C67D/C77D+: cursor up to 256x256, OLUT allowed, two output scaler taps. */
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_USAGE_BOUNDS, is_c67d_plus ? 0x1014U : 0x4U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_RASTER_SIZE,
				((m->vtotal & 0x7fffU) << 16) |
				(m->htotal & 0x7fffU));
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_RASTER_SYNC,
				(((sync_h - 1U) & 0x7fffU) << 16) |
				((sync_w - 1U) & 0x7fffU));
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_RASTER_BLK_END,
				(((v_blank_end - 1U) & 0x7fffU) << 16) |
				((h_blank_end - 1U) & 0x7fffU));
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_RASTER_BLK_ST,
				(((v_blank_start - 1U) & 0x7fffU) << 16) |
				((h_blank_start - 1U) & 0x7fffU));
		if (min_idle_lead < 2U) {
			min_idle_lead = 2U;
			min_idle_trail = 1U;
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_MIN_FRAME_IDLE,
				((min_idle_trail & 0x7fffU) << 16) |
				(min_idle_lead & 0x7fffU));
		if (is_c67d_plus) {
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_HBLANK_DELAY, 0U);
		}
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_VP_POINT_IN, 0U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_VP_SIZE_IN, vp);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_VP_OUT_ADJUST, 0U);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				hbase + NVDISP_HEAD_SET_VP_SIZE_OUT, vp);
		if (hs->crc_notifier_ready && hs->crc_notifier_ctxdma != 0) {
			/* Arm NVC37D/NVC77D_HEAD_SET_CONTEXT_DMA_CRC + HEAD_SET_CRC_CONTROL:
			 * DP_A/DP_B use PRIMARY_CRC_SF (0x30), while TMDS/HDMI_FRL use
			 * PRIMARY_CRC_SOR(sor) (0x50 + sor) (EvoStartHeadCRC32CaptureC3).
			 * CONTROLLING_CHANNEL bits [4:0] = head's Window channel index. */
			u32 crc_src = (sor_proto == NVDISP_SOR_PROTO_DP_A ||
				       sor_proto == NVDISP_SOR_PROTO_DP_B) ?
				      0x30U : (0x50U + (sor & 0x7U));

			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CONTEXT_DMA_CRC,
					hs->crc_notifier_ctxdma);
			nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
					hbase + NVDISP_HEAD_SET_CRC_CONTROL,
					(crc_src << 12) | (win & 0x1fU));
		}

		kms_hw_push_cursor_core(dev, hbase, commit);

		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_UPDATE, 0U);
		nvdisp_pb_kickoff(core_ctrl, dev->core_put);

		hs->hw_active = true;
		hs->hw_dpy_id = commit->dpy_id;
		hs->hw_sor = sor;
		hs->hw_sor_proto = sor_proto;
		hs->hw_mode = commit->mode;
		hs->hw_fb_format = commit->fb_format;
		hs->hw_cursor_handle_id = cur_handle_id;
		hs->hw_cursor_w = commit->cursor_w;
	} else if (cursor_changed) {
		/* Fast Core update for cursor image/enable change without modeset or link retrain. */
		if (!nvdisp_pb_make_room(core_ctrl, &dev->core_pb, &dev->core_put, 64U))
			return -EBUSY;
		kms_hw_push_cursor_core(dev, hbase, commit);
		nvdisp_pb_push1(&dev->core_pb, &dev->core_put,
				NVDISP_CORE_UPDATE, 0U);
		nvdisp_pb_kickoff(core_ctrl, dev->core_put);
		hs->hw_cursor_handle_id = cur_handle_id;
		hs->hw_cursor_w = commit->cursor_w;
	}

	/* 2. Program Window[head] channel surface geometry, format, storage & address (fast flip path). */
	if (will_flip) {
		u32 fmt = nvdisp_fourcc_to_hw_fmt(dev->caps.window_channel_class,
						  commit->fb_format);
		u32 wh = ((commit->fb_height & 0x7fffU) << 16) |
			 (commit->fb_width & 0x7fffU);
		bool is_bl = (commit->fb_modifier == 0ULL) ? false :
			     (((commit->fb_modifier >> 56) == 0x03ULL) ?
			      ((commit->fb_modifier & 0x10ULL) != 0ULL) :
			      (commit->primary_mem ? (commit->primary_mem->block_linear != 0) : false));
		bool is_vid = commit->primary_mem ? (commit->primary_mem->is_vidmem != 0) : false;
		u32 storage;
		u64 addr = is_vid ? (commit->primary_mem->vram_offset + commit->fb_offset)
				  : (commit->primary_dma_addr + commit->fb_offset);

		/* Never emit a Blackwell C9/CA VALID=1 surface descriptor pointing at DMA 0x0. */
		if (dev->caps.window_channel_class >= 0xc97eU && addr == 0ULL)
			goto out_cursor_imm;

		if (is_bl) {
			u32 log2_gobs = 4U;
			if ((commit->fb_modifier >> 56) == 0x03ULL)
				log2_gobs = (u32)(commit->fb_modifier & 0xfULL);
			storage = log2_gobs & 0xfU;
		} else {
			/* Pitch storage: 0x10 on C3/C5 (Volta/Turing), 0x00 on C6+ (Ampere/Ada+). */
			storage = (dev->caps.window_channel_class >= 0xc67eU) ? 0x00U : 0x10U;
		}

		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_SIZE, wh);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_STORAGE, storage);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_PARAMS, fmt);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_PLANAR_STRG0,
				(commit->fb_pitch >> 6) & 0x1fffU);
		if (dev->caps.window_channel_class >= 0xc97eU) {
			/* Blackwell C9+ aperture: VIDMEM = 0x4, SYSMEM_COH = 0xc (nvdisp_pushbuf.rs). */
			u32 aperture = is_vid ? 0x4U : 0xcU;
			u32 lo = ((u32)(addr & ~0xfULL)) |
				 (is_bl ? 0x2U : 0x0U) | aperture | 0x1U;
			nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
					NVDISP_WIN_SET_SURF_HI_ISO0, (u32)(addr >> 32));
			nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
					NVDISP_WIN_SET_SURF_LO_ISO0, lo);
		} else if (commit->primary_mem && commit->primary_mem->rm_ctxdma_handle != 0) {
			nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
					NVDISP_WIN_SET_CTX_DMA_ISO0,
					commit->primary_mem->rm_ctxdma_handle);
			nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
					NVDISP_WIN_SET_OFFSET_ISO0,
					(u32)(commit->fb_offset >> 8));
		}
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_CROPPED_SIZE_IN, wh);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_SIZE_OUT, wh);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_SET_CONTROL, 0U);
		nvdisp_pb_push1(&dev->win_pb[head], &dev->win_put[head],
				NVDISP_WIN_UPDATE, commit->tearing ? 0x1U : 0x0U);
		nvdisp_pb_kickoff(win_ctrl, dev->win_put[head]);
	}

	/* 3. Update CursorImm PIO hotspot position if a hardware cursor is attached. */
out_cursor_imm:
	if (commit->cursor_mem && dev->cursor_ready[head] &&
	    dev->caps.cursor_channel_class != 0) {
		void __iomem *cur_ctrl = dev->disp_bar0 + 0x58000U +
					 head * NV_UDISP_CHANNEL_STRIDE;
		u32 pos = (((u32)commit->cursor_y & 0xffffU) << 16) |
			  ((u32)commit->cursor_x & 0xffffU);

		if (readl(cur_ctrl + 0x008U) >= 2U) {
			writel(pos, cur_ctrl + 0x208U);
			writel(0U, cur_ctrl + 0x200U);
		}
	}
	return 0;
}

static int kms_commit_head(struct nv_rs_kms_device *dev,
			   const struct nv_rs_kms_head_commit *commit)
{
	struct nv_rs_kms_head_state *hs;
	int ret;

	if (!dev || !commit || commit->head >= dev->num_heads)
		return -EINVAL;

	hs = &dev->heads[commit->head];
	mutex_lock(&nv_rs_kms_lock);
	ret = kms_hw_commit_head(dev, commit);
	if (ret == 0) {
		hs->active = commit->enable;
		hs->dpy_id = commit->dpy_id;
		if (commit->enable) {
			hs->mode = commit->mode;
			hs->flip_seq++;
		}
	}
	mutex_unlock(&nv_rs_kms_lock);
	return ret;
}

static int kms_enable_vblank(struct nv_rs_kms_device *dev, u32 head)
{
	struct nv_rs_kms_head_state *hs;
	unsigned long flags;

	if (!dev || head >= dev->num_heads)
		return -EINVAL;

	hs = &dev->heads[head];
	spin_lock_irqsave(&hs->vblank_work_lock, flags);
	atomic_set(&hs->hw_vblank_seen, 0);
	if (atomic_xchg(&hs->vblank_enabled, 1) == 0 && nv_rs_kms_wq)
		queue_delayed_work(nv_rs_kms_wq, &hs->vblank_work,
				   kms_vblank_delay_jiffies(hs));
	spin_unlock_irqrestore(&hs->vblank_work_lock, flags);
	return 0;
}

static void kms_disable_vblank(struct nv_rs_kms_device *dev, u32 head)
{
	struct nv_rs_kms_head_state *hs;
	unsigned long flags;

	if (!dev || head >= dev->num_heads)
		return;

	hs = &dev->heads[head];
	/* Use irq-safe spinlock (never sleeping mutex) because DRM core invokes
	 * disable_vblank from its softirq vblank-disable timer with IRQs disabled. */
	spin_lock_irqsave(&hs->vblank_work_lock, flags);
	atomic_set(&hs->vblank_enabled, 0);
	if (atomic_read(&hs->vblank_waiters_count) == 0)
		cancel_delayed_work(&hs->vblank_work);
	spin_unlock_irqrestore(&hs->vblank_work_lock, flags);
}

static int kms_get_crc32(struct nv_rs_kms_device *dev, u32 head,
			 u32 *comp_crc, u32 *rg_crc, u32 *out_crc)
{
	struct nv_rs_kms_head_state *hs;
	const u32 *src;
	u32 *words;
	int i, rc;

	if (!dev || head >= dev->num_heads)
		return -EINVAL;
	if (comp_crc)
		*comp_crc = 0;
	if (rg_crc)
		*rg_crc = 0;
	if (out_crc)
		*out_crc = 0;
	hs = &dev->heads[head];
	if (!dev->disp_bar0 || !dev->hw_channels_ready ||
	    !hs->crc_notifier_ready || !hs->crc_notifier_buf.cpu_va)
		return -ENODEV;
	words = kmalloc_array(336u, sizeof(u32), GFP_KERNEL);
	if (!words)
		return -ENOMEM;
	src = (const u32 *)hs->crc_notifier_buf.cpu_va;
	rmb();
	for (i = 0; i < 336; i++)
		words[i] = READ_ONCE(src[i]);
	rc = nv_rs_nvkms_decode_crc32_notifier(words, comp_crc, rg_crc, out_crc);
	kfree(words);
	return rc;
}

/* ---- Semaphore Surface Explicit Sync Engine ---- */

static struct nv_rs_kms_semsurf *kms_semsurf_create(struct nv_rs_kms_device *dev,
						    u64 size)
{
	struct nv_rs_kms_semsurf *ss;
	u64 count;

	(void)dev;
	if (size < sizeof(u64))
		size = PAGE_SIZE;
	count = min_t(u64, size / sizeof(u64), 4096ULL);

	ss = kzalloc(sizeof(*ss), GFP_KERNEL);
	if (!ss)
		return NULL;
	ss->values = kvcalloc(count, sizeof(u64), GFP_KERNEL);
	if (!ss->values) {
		kfree(ss);
		return NULL;
	}
	ss->count = count;
	spin_lock_init(&ss->lock);
	INIT_LIST_HEAD(&ss->waiters);
	return ss;
}

static struct nv_rs_kms_semsurf *kms_semsurf_import(struct nv_rs_kms_device *dev,
						    u32 rm_client, u32 rm_object,
						    u64 size)
{
	struct nv_rs_kms_semsurf *ss;

	ss = kms_semsurf_create(dev, size);
	if (!ss)
		return NULL;
	if (dev && dev->h_client && rm_client != 0 && rm_object != 0) {
		u32 h_dup = 0x000b0000U +
			    ((u32)atomic64_inc_return(&nv_rs_kms_handle_gen) & 0xffffU);
		/* Exact `nvKmsKapiImportSemaphoreSurface` sequence:
		 * 1. DupObject (0x37) the user's 0x00da NV_SEMAPHORE_SURFACE under h_subdevice.
		 * 2. NV_SEMSURF_CTRL_CMD_REF_MEMORY (0x00da0001, 8 bytes) to get backing mem handles. */
		if (kms_rm_dup(dev->h_client, NV_KMS_H_SUBDEVICE, h_dup,
			       rm_client, rm_object, 0) == 0) {
			u32 ref_mem[2] = { 0, 0 };

			ss->rm_client = dev->h_client;
			ss->rm_semsurf_handle = h_dup;
			if (kms_rm_control(dev->h_client, h_dup, 0x00da0001U,
					   ref_mem, sizeof(ref_mem)) == 0) {
				ss->rm_sem_mem_handle = ref_mem[0];
				ss->rm_max_mem_handle = ref_mem[1];
			}
		}
	}
	return ss;
}

static void kms_semsurf_destroy(struct nv_rs_kms_device *dev,
				struct nv_rs_kms_semsurf *ss)
{
	struct nv_rs_kms_semsurf_waiter *w, *tmp;
	LIST_HEAD(pending);
	unsigned long flags;

	if (!ss)
		return;

	spin_lock_irqsave(&ss->lock, flags);
	list_splice_init(&ss->waiters, &pending);
	spin_unlock_irqrestore(&ss->lock, flags);

	list_for_each_entry_safe(w, tmp, &pending, link) {
		list_del(&w->link);
		kfree(w);
	}
	if (dev && ss->rm_client != 0) {
		if (ss->rm_max_mem_handle &&
		    ss->rm_max_mem_handle != ss->rm_sem_mem_handle)
			kms_rm_free(ss->rm_client, NV_KMS_H_DEVICE, ss->rm_max_mem_handle);
		if (ss->rm_sem_mem_handle)
			kms_rm_free(ss->rm_client, NV_KMS_H_DEVICE, ss->rm_sem_mem_handle);
		if (ss->rm_semsurf_handle)
			kms_rm_free(ss->rm_client, NV_KMS_H_SUBDEVICE, ss->rm_semsurf_handle);
	}
	kvfree(ss->values);
	kfree(ss);
}

static u64 kms_semsurf_read(struct nv_rs_kms_semsurf *ss, u64 index)
{
	unsigned long flags;
	u64 val = 0;

	if (!ss || index >= ss->count)
		return 0;
	spin_lock_irqsave(&ss->lock, flags);
	val = ss->values[index];
	spin_unlock_irqrestore(&ss->lock, flags);
	return val;
}

static int kms_semsurf_signal(struct nv_rs_kms_semsurf *ss, u64 index, u64 value)
{
	struct nv_rs_kms_semsurf_waiter *w, *tmp;
	LIST_HEAD(ready);
	unsigned long flags;

	if (!ss || index >= ss->count)
		return -EINVAL;

	spin_lock_irqsave(&ss->lock, flags);
	ss->values[index] = value;
	list_for_each_entry_safe(w, tmp, &ss->waiters, link) {
		if (w->index == index && value >= w->wait_value) {
			w->armed = false;
			list_move_tail(&w->link, &ready);
		}
	}
	spin_unlock_irqrestore(&ss->lock, flags);

	list_for_each_entry_safe(w, tmp, &ready, link) {
		nv_rs_kms_semsurf_cb_t cb = w->cb;
		void *ctx = w->ctx;

		list_del(&w->link);
		kfree(w);
		if (cb)
			cb(ctx);
	}
	return 0;
}

static int kms_semsurf_register_waiter(struct nv_rs_kms_semsurf *ss,
				       u64 index, u64 wait_value,
				       nv_rs_kms_semsurf_cb_t cb, void *ctx,
				       struct nv_rs_kms_semsurf_waiter **out_waiter)
{
	struct nv_rs_kms_semsurf_waiter *w;
	unsigned long flags;
	unsigned long id;

	if (!ss || index >= ss->count || !out_waiter)
		return -EINVAL;
	*out_waiter = NULL;

	w = kzalloc(sizeof(*w), GFP_KERNEL);
	if (!w)
		return -ENOMEM;

	do {
		id = (unsigned long)atomic_long_inc_return(&nv_rs_kms_waiter_id_gen);
	} while (id == 0);

	spin_lock_irqsave(&ss->lock, flags);
	if (ss->values[index] >= wait_value) {
		spin_unlock_irqrestore(&ss->lock, flags);
		kfree(w);
		return 1; /* Already signaled. */
	}
	w->id = id;
	w->index = index;
	w->wait_value = wait_value;
	w->cb = cb;
	w->ctx = ctx;
	w->armed = true;
	*out_waiter = (struct nv_rs_kms_semsurf_waiter *)(uintptr_t)id;
	list_add_tail(&w->link, &ss->waiters);
	spin_unlock_irqrestore(&ss->lock, flags);

	return 0;
}

static bool kms_semsurf_cancel_waiter(struct nv_rs_kms_semsurf *ss,
				      struct nv_rs_kms_semsurf_waiter *waiter)
{
	struct nv_rs_kms_semsurf_waiter *w, *tmp, *matched = NULL;
	unsigned long target_id = (unsigned long)(uintptr_t)waiter;
	unsigned long flags;

	if (!ss || target_id == 0)
		return false;

	spin_lock_irqsave(&ss->lock, flags);
	list_for_each_entry_safe(w, tmp, &ss->waiters, link) {
		if (w->id == target_id) {
			list_del(&w->link);
			matched = w;
			break;
		}
	}
	spin_unlock_irqrestore(&ss->lock, flags);

	if (matched) {
		kfree(matched);
		return true;
	}
	return false;
}

static struct nv_rs_kms_device *kms_open_for_rm_device(u32 rm_device_id)
{
	u32 gpu_ids[NV_RS_KMS_MAX_GPUS];
	u32 count;
	u32 gpu_id = 0;
	struct nv_rs_kms_device *dev = NULL;

	count = kms_enumerate_gpus(gpu_ids, NV_RS_KMS_MAX_GPUS);
	if (rm_device_id < count)
		gpu_id = gpu_ids[rm_device_id];
	else if (!virtual_display)
		return NULL;

	if (kms_open_device(gpu_id, &dev) != 0)
		return NULL;
	return dev;
}

static int kms_publish_perm_grant_fd(s32 fd, u64 owner_id, u32 owner_dev_handle,
				     u32 rm_dev_id, u32 perm_type,
				     const u8 *payload);

static int kms_grant_permissions(struct nv_rs_kms_device *dev, u64 issuer_id,
				 s32 fd, u32 dpy_id, u32 type)
{
	u8 payload[128];
	u32 eff_dpy = dpy_id ? dpy_id : 1u;
	u32 rm_inst = 0;
	int rc;

	/* Stock 580.178.04 nvidia-drm-drv.c:1375 admits MODESET (2) and SUB_OWNER (3)
	 * on DRM_IOCTL_NVIDIA_GRANT_PERMISSIONS (NV_DRM_PERMISSIONS_TYPE_MODESET/SUB_OWNER). */
	if (!dev || issuer_id == 0 || fd < 0 || (type != 2U && type != 3U))
		return -EINVAL;
	rc = kms_find_device_instance_strict(dev->gpu_id, &rm_inst);
	if (rc != 0)
		return rc;
	memset(payload, 0, sizeof(payload));
	memcpy(payload, &eff_dpy, sizeof(eff_dpy));
	return kms_publish_perm_grant_fd(fd, issuer_id, 1u, rm_inst, type, payload);
}

static int kms_revoke_permissions(struct nv_rs_kms_device *dev, u64 issuer_id,
				  u32 dpy_id, u32 type)
{
	u32 rm_inst = 0;
	int rc;

	if (!dev || issuer_id == 0 || (type != 2U && type != 3U))
		return -EINVAL;
	rc = kms_find_device_instance_strict(dev->gpu_id, &rm_inst);
	if (rc != 0)
		return rc;
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_perm_revoke(issuer_id, rm_inst, 1u << type, dpy_id);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	return rc;
}

static void kms_release_issuer_permissions(u64 issuer_id)
{
	if (issuer_id == 0)
		return;
	mutex_lock(&nv_rs_modeset_owner_lock);
	nv_rs_nvkms_state_rel_file(issuer_id);
	mutex_unlock(&nv_rs_modeset_owner_lock);
}

int nv_rs_kms_get_ops(struct nv_rs_kms_ops *out_ops)
{
	if (!out_ops)
		return -EINVAL;
	memset(out_ops, 0, sizeof(*out_ops));
	out_ops->enumerate_gpus          = kms_enumerate_gpus;
	out_ops->set_drm_callbacks       = kms_set_drm_callbacks;
	out_ops->open_device             = kms_open_device;
	out_ops->close_device            = kms_close_device;
	out_ops->get_gpu_caps            = kms_get_gpu_caps;
	out_ops->query_connectors        = kms_query_connectors;
	out_ops->get_edid                = kms_get_edid;
	out_ops->alloc_memory            = kms_alloc_memory;
	out_ops->import_memory           = kms_import_memory;
	out_ops->import_memory_fd        = kms_import_memory_fd;
	out_ops->export_memory           = kms_export_memory;
	out_ops->export_memory_fd        = kms_export_memory_fd;
	out_ops->export_dmabuf_sgt_fd    = kms_export_dmabuf_sgt_fd;
	out_ops->free_memory             = kms_free_memory;
	out_ops->commit_head             = kms_commit_head;
	out_ops->enable_vblank           = kms_enable_vblank;
	out_ops->disable_vblank          = kms_disable_vblank;
	out_ops->get_crc32               = kms_get_crc32;
	out_ops->semsurf_create          = kms_semsurf_create;
	out_ops->semsurf_import          = kms_semsurf_import;
	out_ops->semsurf_destroy         = kms_semsurf_destroy;
	out_ops->semsurf_read            = kms_semsurf_read;
	out_ops->semsurf_signal          = kms_semsurf_signal;
	out_ops->semsurf_register_waiter = kms_semsurf_register_waiter;
	out_ops->semsurf_cancel_waiter   = kms_semsurf_cancel_waiter;
	out_ops->grant_permissions       = kms_grant_permissions;
	out_ops->revoke_permissions      = kms_revoke_permissions;
	out_ops->release_issuer_permissions = kms_release_issuer_permissions;
	return 0;
}
EXPORT_SYMBOL(nv_rs_kms_get_ops);

/* ---- Userspace /dev/nvidia-rs-modeset (/dev/nvidia-modeset) chardev ---- */

/* Exact NvKmsIoctlParams UAPI from 580.178.04 nvkms-ioctl.h. */
struct nv_rs_kms_ioctl_params {
	u32 cmd;
	u32 size;
	u64 address;
};

#define NV_RS_KMS_IOCTL_MAGIC 'm'
#define NV_RS_KMS_IOCTL_CMD   0
#define NV_RS_KMS_IOCTL_IOWR \
	_IOWR(NV_RS_KMS_IOCTL_MAGIC, NV_RS_KMS_IOCTL_CMD, struct nv_rs_kms_ioctl_params)

/*
 * Exact NvKmsIoctlCommand values verified directly from stock 580.178.04
 * nvidia-modeset.ko nvKmsIoctl dispatch table (.rodata+0x25ee0, 66 entries,
 * which retains NVKMS_IOCTL_CHECK_LUT_NOTIFIER at index 13).
 */
#define NV_RS_KMS_CMD_ALLOC_DEVICE                 0u
#define NV_RS_KMS_CMD_FREE_DEVICE                  1u
#define NV_RS_KMS_CMD_QUERY_DISP                   2u
#define NV_RS_KMS_CMD_QUERY_CONNECTOR_STATIC_DATA  3u
#define NV_RS_KMS_CMD_QUERY_CONNECTOR_DYNAMIC_DATA 4u
#define NV_RS_KMS_CMD_QUERY_DPY_STATIC_DATA        5u
#define NV_RS_KMS_CMD_QUERY_DPY_DYNAMIC_DATA       6u
#define NV_RS_KMS_CMD_VALIDATE_MODE_INDEX          7u
#define NV_RS_KMS_CMD_VALIDATE_MODE                8u
#define NV_RS_KMS_CMD_SET_MODE                     9u
#define NV_RS_KMS_CMD_SET_CURSOR_IMAGE             10u
#define NV_RS_KMS_CMD_MOVE_CURSOR                  11u
#define NV_RS_KMS_CMD_SET_LUT                      12u
#define NV_RS_KMS_CMD_CHECK_LUT_NOTIFIER           13u
#define NV_RS_KMS_CMD_IDLE_BASE_CHANNEL            14u
#define NV_RS_KMS_CMD_FLIP                         15u
#define NV_RS_KMS_CMD_DECLARE_DYNAMIC_DPY_INTEREST 16u
#define NV_RS_KMS_CMD_REGISTER_SURFACE             17u
#define NV_RS_KMS_CMD_UNREGISTER_SURFACE           18u
#define NV_RS_KMS_CMD_GRANT_SURFACE                19u
#define NV_RS_KMS_CMD_ACQUIRE_SURFACE              20u
#define NV_RS_KMS_CMD_RELEASE_SURFACE              21u
#define NV_RS_KMS_CMD_SET_DPY_ATTRIBUTE            22u
#define NV_RS_KMS_CMD_GET_DPY_ATTRIBUTE            23u
#define NV_RS_KMS_CMD_GET_DPY_ATTRIBUTE_VALID_VALUES 24u
#define NV_RS_KMS_CMD_SET_DISP_ATTRIBUTE           25u
#define NV_RS_KMS_CMD_GET_DISP_ATTRIBUTE           26u
#define NV_RS_KMS_CMD_GET_DISP_ATTRIBUTE_VALID_VALUES 27u
#define NV_RS_KMS_CMD_QUERY_FRAMELOCK              28u
#define NV_RS_KMS_CMD_SET_FRAMELOCK_ATTRIBUTE      29u
#define NV_RS_KMS_CMD_GET_FRAMELOCK_ATTRIBUTE      30u
#define NV_RS_KMS_CMD_GET_FRAMELOCK_ATTRIBUTE_VALID_VALUES 31u
#define NV_RS_KMS_CMD_GET_NEXT_EVENT               32u
#define NV_RS_KMS_CMD_DECLARE_EVENT_INTEREST       33u
#define NV_RS_KMS_CMD_CLEAR_UNICAST_EVENT          34u
#define NV_RS_KMS_CMD_GET_3DVISION_DONGLE_PARAM_BYTES 35u
#define NV_RS_KMS_CMD_SET_3DVISION_AEGIS_PARAMS    36u
#define NV_RS_KMS_CMD_SET_LAYER_POSITION           37u
#define NV_RS_KMS_CMD_GRAB_OWNERSHIP               38u
#define NV_RS_KMS_CMD_RELEASE_OWNERSHIP            39u
#define NV_RS_KMS_CMD_GRANT_PERMISSIONS            40u
#define NV_RS_KMS_CMD_ACQUIRE_PERMISSIONS          41u
#define NV_RS_KMS_CMD_REVOKE_PERMISSIONS           42u
#define NV_RS_KMS_CMD_QUERY_DPY_CRC32              43u
#define NV_RS_KMS_CMD_REGISTER_DEFERRED_REQUEST_FIFO 44u
#define NV_RS_KMS_CMD_UNREGISTER_DEFERRED_REQUEST_FIFO 45u
#define NV_RS_KMS_CMD_ALLOC_SWAP_GROUP             46u
#define NV_RS_KMS_CMD_FREE_SWAP_GROUP              47u
#define NV_RS_KMS_CMD_JOIN_SWAP_GROUP              48u
#define NV_RS_KMS_CMD_LEAVE_SWAP_GROUP             49u
#define NV_RS_KMS_CMD_SET_SWAP_GROUP_CLIP_LIST     50u
#define NV_RS_KMS_CMD_GRANT_SWAP_GROUP             51u
#define NV_RS_KMS_CMD_ACQUIRE_SWAP_GROUP           52u
#define NV_RS_KMS_CMD_RELEASE_SWAP_GROUP           53u
#define NV_RS_KMS_CMD_SWITCH_MUX                   54u
#define NV_RS_KMS_CMD_GET_MUX_STATE                55u
#define NV_RS_KMS_CMD_ENABLE_VBLANK_SYNC_OBJECT    56u
#define NV_RS_KMS_CMD_DISABLE_VBLANK_SYNC_OBJECT   57u
#define NV_RS_KMS_CMD_NOTIFY_VBLANK                58u
#define NV_RS_KMS_CMD_SET_FLIPLOCK_GROUP           59u
#define NV_RS_KMS_CMD_ENABLE_VBLANK_SEM_CONTROL    60u
#define NV_RS_KMS_CMD_DISABLE_VBLANK_SEM_CONTROL   61u
#define NV_RS_KMS_CMD_ACCEL_VBLANK_SEM_CONTROLS    62u
#define NV_RS_KMS_CMD_580_CMD_63                   63u
#define NV_RS_KMS_CMD_580_CMD_64                   64u
#define NV_RS_KMS_CMD_FRAMEBUFFER_CONSOLE_DISABLED 65u
#define NV_RS_KMS_CMD_MAX                          66u
#define NV_RS_KMS_VERSION_LEN                      32u
#define NV_RS_KMS_ALLOC_DEVICE_REPLY_OFFSET        624u
#define NV_RS_KMS_ALLOC_DEVICE_STATUS_SUCCESS      0u
#define NV_RS_KMS_MAX_DEVICES_PER_FILE             16u
#define NV_RS_KMS_MAX_RM_DEVICES                   32u
#define NV_RS_KMS_MAX_SWAP_GROUPS_PER_FILE         16u
#define NV_RS_KMS_MAX_SURFACE_BACKINGS_PER_FILE    64u
#define NV_RS_KMS_REGISTER_SURFACE_SIZE            152u
#define NV_RS_KMS_REGISTER_SURFACE_REPLY_OFFSET    144u
#define NV_RS_KMS_UNREGISTER_SURFACE_SIZE          16u
#define NV_RS_KMS_GRANT_SURFACE_SIZE               16u
#define NV_RS_KMS_ACQUIRE_SURFACE_SIZE             12u
#define NV_RS_KMS_RELEASE_SURFACE_SIZE             12u
#define NV_RS_FD_ROLE_FRESH                        0
#define NV_RS_FD_ROLE_CLIENT                       1
#define NV_RS_FD_ROLE_GRANT                        2
#define NV_RS_FD_ROLE_GRANT_PERM                   3
#define NV_RS_FD_ROLE_GRANT_SG                     4
#define NV_RS_FD_ROLE_UNICAST_EVENT                5
#define NV_RS_FD_ROLE_RESERVING                    6
#define NV_RS_KMS_EVENT_QUEUE_CAP                  16u
#define NV_RS_KMS_GET_NEXT_EVENT_SIZE              48u
#define NV_RS_KMS_GET_NEXT_EVENT_REPLY_OFFSET      8u
#define NV_RS_KMS_GET_NEXT_EVENT_REPLY_SIZE        40u
#define NV_RS_KMS_SIMPLE_8B_SIZE                   8u
#define NV_RS_KMS_ALLOC_SWAP_GROUP_SIZE            40u
#define NV_RS_KMS_ALLOC_SWAP_GROUP_REPLY_OFFSET    36u
#define NV_RS_KMS_FREE_SWAP_GROUP_SIZE             12u
#define NV_RS_KMS_FREE_SWAP_GROUP_REPLY_OFFSET     8u

/*
 * Exact 580.178.04 sizeof(struct NvKms*Params) table lives in Rust
 * (nv_rs_core::nvkms::NVKMS_PARAM_SIZES_580) and is queried via
 * nv_rs_nvkms_param_size_580().
 */

struct nv_rs_kms_alloc_device_req_head {
	char version_string[NV_RS_KMS_VERSION_LEN];
	u32 rm_device_id;
	u32 mig_device;
};

struct nv_rs_kms_alloc_device_reply_head {
	u32 status;
	u32 device_handle;
	u32 subdevice_mask;
	u32 num_heads;
	u32 num_disps;
	u32 disp_handles[8];
};

struct nv_rs_kms_free_device_req {
	u32 device_handle;
};

struct nv_rs_kms_device_slot {
	bool in_use;
	bool has_ownership;
	bool conns_valid;
	u32 handle;
	u32 rm_device_id;
	u32 mig_device;
	u32 num_disps;
	u32 num_heads;
	u32 num_conns;
	u32 dynamic_dpy_interest_mask;
	struct nv_rs_kms_device *kms_dev;
	struct nv_rs_kms_connector_info conns[NV_RS_KMS_MAX_CONNECTORS];
};

struct nv_rs_kms_event_item {
	u32 type;
	u32 device_handle;
	u32 disp_handle;
	u32 head;
	u64 seq;
	u64 reserved;
};

struct nv_rs_kms_surface_backing {
	struct dma_buf *dmabuf;
	struct file *rm_filp;
};

struct nv_rs_modeset_file {
	struct list_head open_link;
	struct mutex lock;
	wait_queue_head_t event_wq;
	atomic_t fd_role;
	u32 next_handle;
	u32 event_interest_mask;
	bool unicast_event_pending;
	u32 ev_head;
	u32 ev_tail;
	struct nv_rs_kms_event_item events[NV_RS_KMS_EVENT_QUEUE_CAP];
	struct nv_rs_kms_device_slot devices[NV_RS_KMS_MAX_DEVICES_PER_FILE];
};

static DEFINE_SPINLOCK(nv_rs_modeset_files_lock);
static LIST_HEAD(nv_rs_modeset_open_files);

static void nv_rs_modeset_broadcast_hotplug_event(u32 gpu_id, u32 dpy_mask)
{
	struct nv_rs_modeset_file *f;
	unsigned long flags;

	spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
	list_for_each_entry(f, &nv_rs_modeset_open_files, open_link) {
		u32 i;
		u32 tail;
		u32 next_tail;
		bool want_dpy_changed = (f->event_interest_mask & (1u << 0)) != 0;

		for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
			struct nv_rs_kms_device_slot *slot = &f->devices[i];

			if (!slot->in_use || slot->rm_device_id != gpu_id)
				continue;
			if (!want_dpy_changed &&
			    (slot->dynamic_dpy_interest_mask & dpy_mask) == 0)
				continue;
			tail = f->ev_tail;
			next_tail = (tail + 1u) % NV_RS_KMS_EVENT_QUEUE_CAP;
			if (next_tail == READ_ONCE(f->ev_head))
				break;
			{
				struct nv_rs_kms_event_item *ev = &f->events[tail];

				ev->type = 0u; /* NVKMS_EVENT_TYPE_DPY_CHANGED */
				ev->device_handle = slot->handle;
				ev->disp_handle = 1u;
				ev->head = dpy_mask; /* NvKmsEventDpyChanged::dpyId */
				ev->seq = 0;
				ev->reserved = 0;
				smp_store_release(&f->ev_tail, next_tail);
				wake_up_interruptible(&f->event_wq);
			}
		}
	}
	spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
}

static const struct file_operations nv_rs_modeset_fops;

static void nv_rs_modeset_drain_reaped_backings_locked(void)
{
	u64 tok;

	while ((tok = nv_rs_nvkms_surface_pop_reaped_backing()) != 0) {
		struct nv_rs_kms_surface_backing *b =
			(struct nv_rs_kms_surface_backing *)(uintptr_t)tok;

		if (b->dmabuf)
			dma_buf_put(b->dmabuf);
		if (b->rm_filp)
			fput(b->rm_filp);
		kfree(b);
	}
}

static void nv_rs_modeset_release_owner_locked(struct nv_rs_modeset_file *f,
					       u32 device_handle,
					       bool all_for_file)
{
	u64 file_id = (u64)(uintptr_t)f;

	if (all_for_file) {
		nv_rs_nvkms_ownership_release_file(file_id);
		nv_rs_nvkms_surface_release_file(file_id);
		nv_rs_nvkms_state_rel_file(file_id);
	} else {
		nv_rs_nvkms_ownership_release_device(file_id, device_handle);
		nv_rs_nvkms_surface_release_device(file_id, device_handle);
		nv_rs_nvkms_state_rel_dev(file_id, device_handle);
	}
	nv_rs_modeset_drain_reaped_backings_locked();
}

static bool nv_rs_modeset_is_owner_locked(const struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_device_slot *dev)
{
	if (!dev)
		return false;
	return nv_rs_nvkms_ownership_is_owner(dev->rm_device_id,
					      (u64)(uintptr_t)f,
					      dev->handle) != 0;
}

static int nv_rs_modeset_open(struct inode *inode, struct file *file)
{
	struct nv_rs_modeset_file *f;

	(void)inode;
	f = kzalloc(sizeof(*f), GFP_KERNEL);
	if (!f)
		return -ENOMEM;
	mutex_init(&f->lock);
	init_waitqueue_head(&f->event_wq);
	f->next_handle = 1;
	{
		unsigned long flags;

		spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
		list_add_tail(&f->open_link, &nv_rs_modeset_open_files);
		spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
	}
	file->private_data = f;
	return 0;
}

static int nv_rs_modeset_release(struct inode *inode, struct file *file)
{
	struct nv_rs_modeset_file *f = file->private_data;
	struct nv_rs_kms_device *to_close[NV_RS_KMS_MAX_DEVICES_PER_FILE];
	u32 n_close = 0;
	u32 i;

	(void)inode;
	if (f) {
		{
			unsigned long flags;

			spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
			list_del_init(&f->open_link);
			spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
		}
		mutex_lock(&nv_rs_modeset_owner_lock);
		mutex_lock(&f->lock);
		for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
			if (f->devices[i].in_use && f->devices[i].kms_dev) {
				to_close[n_close++] = f->devices[i].kms_dev;
				f->devices[i].kms_dev = NULL;
			}
			f->devices[i].in_use = false;
		}
		nv_rs_modeset_release_owner_locked(f, 0, true);
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);

		for (i = 0; i < n_close; i++) {
			kms_cancel_vblank_waiters(to_close[i], f, 0, false);
			kms_close_device(to_close[i]);
		}
	}
	file->private_data = NULL;
	kfree(f);
	return 0;
}

static void nv_rs_modeset_signal_unicast_file(struct file *ev_filp)
{
	struct nv_rs_modeset_file *ev_f;

	if (!ev_filp || !ev_filp->private_data)
		return;
	ev_f = ev_filp->private_data;
	mutex_lock(&ev_f->lock);
	ev_f->unicast_event_pending = true;
	wake_up_interruptible(&ev_f->event_wq);
	mutex_unlock(&ev_f->lock);
}

static int kms_publish_perm_grant_fd(s32 fd, u64 owner_id, u32 owner_dev_handle,
				     u32 rm_dev_id, u32 perm_type,
				     const u8 *payload)
{
	struct file *filp;
	struct nv_rs_modeset_file *grant_f;
	int rc;

	if (fd < 0 || !payload)
		return -EINVAL;
	filp = fget(fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	grant_f = filp->private_data;
	if (atomic_cmpxchg(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH, NV_RS_FD_ROLE_GRANT_PERM) !=
	    NV_RS_FD_ROLE_FRESH) {
		fput(filp);
		return -EINVAL;
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_perm_grant(owner_id, owner_dev_handle, rm_dev_id,
				    (u64)(uintptr_t)grant_f, perm_type, payload);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
	fput(filp);
	return rc;
}

static long nv_rs_modeset_alloc_device(struct nv_rs_modeset_file *f,
				       const struct nv_rs_kms_ioctl_params *p)
{
	struct nv_rs_kms_alloc_device_req_head req;
	struct nv_rs_kms_alloc_device_reply_head head;
	struct nv_rs_kms_device_slot *slot = NULL;
	struct nv_rs_kms_device *kms_dev = NULL;
	struct nv_rs_kms_connector_info *conns = NULL;
	u32 num_conns = 0;
	bool conns_valid = false;
	u32 num_heads = 0;
	u32 num_disps = 0;
	size_t reply_len;
	u8 *zeros;
	u32 i;
	u32 handle = 0;

	if (!p->address || p->size < NV_RS_KMS_ALLOC_DEVICE_REPLY_OFFSET + sizeof(head))
		return -EINVAL;
	if (p->size > 65536u || p->address > U64_MAX - p->size)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	{
		int rc = nv_rs_nvkms_validate_alloc_device(p->address, p->size,
							   req.rm_device_id, req.mig_device);
		if (rc)
			return rc;
	}

	conns = kcalloc(NV_RS_KMS_MAX_CONNECTORS, sizeof(*conns), GFP_KERNEL);
	if (!conns)
		return -ENOMEM;

	kms_dev = kms_open_for_rm_device(req.rm_device_id);
	if (kms_dev) {
		if (kms_query_connectors(kms_dev, conns, NV_RS_KMS_MAX_CONNECTORS,
					 &num_conns) == 0)
			conns_valid = true;
		if (kms_dev->caps.display_present || num_conns > 0) {
			num_heads = kms_dev->num_heads ? kms_dev->num_heads : 1u;
			if (num_heads > NV_RS_KMS_MAX_HEADS)
				num_heads = NV_RS_KMS_MAX_HEADS;
			num_disps = 1u;
		}
	}

	mutex_lock(&f->lock);
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (!f->devices[i].in_use) {
			slot = &f->devices[i];
			break;
		}
	}
	if (!slot) {
		mutex_unlock(&f->lock);
		kfree(conns);
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOSPC;
	}

	handle = f->next_handle++;
	if (handle == 0)
		handle = f->next_handle++;
	{
		unsigned long flags;

		spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
		slot->has_ownership = false;
		slot->conns_valid = conns_valid;
		slot->handle = handle;
		slot->rm_device_id = req.rm_device_id;
		slot->mig_device = req.mig_device;
		slot->num_disps = num_disps;
		slot->num_heads = num_heads;
		slot->num_conns = num_conns;
		slot->dynamic_dpy_interest_mask = 0;
		slot->kms_dev = kms_dev;
		if (num_conns > 0)
			memcpy(slot->conns, conns, num_conns * sizeof(*conns));
		slot->in_use = true;
		spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
	}
	mutex_unlock(&f->lock);
	kfree(conns);

	memset(&head, 0, sizeof(head));
	head.status = NV_RS_KMS_ALLOC_DEVICE_STATUS_SUCCESS;
	head.device_handle = handle;
	head.subdevice_mask = 1u;
	head.num_heads = num_heads;
	head.num_disps = num_disps;
	if (num_disps > 0)
		head.disp_handles[0] = 1u;

	reply_len = p->size - NV_RS_KMS_ALLOC_DEVICE_REPLY_OFFSET;
	zeros = kzalloc(reply_len, GFP_KERNEL);
	if (!zeros) {
		struct nv_rs_kms_device *drop_dev = NULL;

		mutex_lock(&nv_rs_modeset_owner_lock);
		mutex_lock(&f->lock);
		if (slot->in_use && slot->handle == handle) {
			drop_dev = slot->kms_dev;
			slot->kms_dev = NULL;
			nv_rs_modeset_release_owner_locked(f, handle, false);
			slot->in_use = false;
			slot->has_ownership = false;
			slot->conns_valid = false;
			slot->handle = 0;
		}
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		if (drop_dev)
			kms_close_device(drop_dev);
		return -ENOMEM;
	}
	memcpy(zeros, &head, sizeof(head));
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + NV_RS_KMS_ALLOC_DEVICE_REPLY_OFFSET,
			 zeros, reply_len)) {
		struct nv_rs_kms_device *drop_dev = NULL;

		kfree(zeros);
		mutex_lock(&nv_rs_modeset_owner_lock);
		mutex_lock(&f->lock);
		if (slot->in_use && slot->handle == handle) {
			drop_dev = slot->kms_dev;
			slot->kms_dev = NULL;
			nv_rs_modeset_release_owner_locked(f, handle, false);
			slot->in_use = false;
			slot->has_ownership = false;
			slot->conns_valid = false;
			slot->handle = 0;
		}
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		if (drop_dev) {
			kms_cancel_vblank_waiters(drop_dev, f, handle, false);
			kms_close_device(drop_dev);
		}
		return -EFAULT;
	}
	kfree(zeros);
	return 0;
}

static long nv_rs_modeset_free_device(struct nv_rs_modeset_file *f,
				      const struct nv_rs_kms_ioctl_params *p)
{
	struct nv_rs_kms_free_device_req req;
	struct nv_rs_kms_device *drop_dev = NULL;
	u32 i;
	bool found = false;

	if (!p->address || p->size < sizeof(req))
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	{
		int rc = nv_rs_nvkms_validate_free_device(p->address, p->size, req.device_handle);
		if (rc)
			return rc;
	}

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (f->devices[i].in_use && f->devices[i].handle == req.device_handle) {
			unsigned long flags;

			spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
			drop_dev = f->devices[i].kms_dev;
			f->devices[i].kms_dev = NULL;
			f->devices[i].in_use = false;
			f->devices[i].has_ownership = false;
			f->devices[i].conns_valid = false;
			f->devices[i].handle = 0;
			f->devices[i].rm_device_id = 0;
			f->devices[i].mig_device = 0;
			f->devices[i].num_disps = 0;
			f->devices[i].num_heads = 0;
			f->devices[i].num_conns = 0;
			f->devices[i].dynamic_dpy_interest_mask = 0;
			spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
			nv_rs_modeset_release_owner_locked(f, req.device_handle, false);
			found = true;
			break;
		}
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (drop_dev) {
		kms_cancel_vblank_waiters(drop_dev, f, req.device_handle, false);
		kms_close_device(drop_dev);
	}
	return found ? 0 : -EINVAL;
}

static struct nv_rs_kms_device_slot *
nv_rs_modeset_find_device_locked(struct nv_rs_modeset_file *f, u32 handle)
{
	u32 i;

	if (handle == 0)
		return NULL;
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (f->devices[i].in_use && f->devices[i].handle == handle)
			return &f->devices[i];
	}
	return NULL;
}

static long nv_rs_modeset_register_surface(struct nv_rs_modeset_file *f,
					   const struct nv_rs_kms_ioctl_params *p)
{
	u8 *buf;
	u32 device_handle;
	u8 use_fd;
	s32 plane0_fd;
	u64 plane0_offset;
	u32 plane0_pitch;
	u64 plane0_size;
	u32 width;
	u32 height;
	u32 layout;
	u32 format;
	u32 rm_device_id = 0;
	u32 surface_handle = 0;
	struct nv_rs_kms_device_slot *dev;
	struct nv_rs_kms_surface_backing *backing;
	struct dma_buf *dmabuf = NULL;
	struct file *rm_filp = NULL;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_REGISTER_SURFACE_SIZE)
		return -EINVAL;
	buf = kmalloc(NV_RS_KMS_REGISTER_SURFACE_SIZE, GFP_KERNEL);
	if (!buf)
		return -ENOMEM;
	if (copy_from_user(buf, (const void __user *)(uintptr_t)p->address,
			   NV_RS_KMS_REGISTER_SURFACE_SIZE)) {
		kfree(buf);
		return -EFAULT;
	}

	/* Exact 580.178.04 NvKmsRegisterSurfaceParams byte offsets (152 bytes). */
	memcpy(&device_handle, buf + 0, sizeof(device_handle));
	use_fd = buf[4];
	memcpy(&plane0_fd, buf + 16, sizeof(plane0_fd));
	memcpy(&plane0_offset, buf + 24, sizeof(plane0_offset));
	memcpy(&plane0_pitch, buf + 32, sizeof(plane0_pitch));
	memcpy(&plane0_size, buf + 40, sizeof(plane0_size));
	memcpy(&width, buf + 112, sizeof(width));
	memcpy(&height, buf + 116, sizeof(height));
	memcpy(&layout, buf + 120, sizeof(layout));
	memcpy(&format, buf + 124, sizeof(format));
	kfree(buf);

	if (!use_fd || plane0_fd < 0)
		return -EINVAL;

	dmabuf = dma_buf_get(plane0_fd);
	if (IS_ERR(dmabuf)) {
		struct file *cand = fget(plane0_fd);

		dmabuf = NULL;
		if (!cand)
			return -EBADF;
		if (!S_ISCHR(file_inode(cand)->i_mode) || imajor(file_inode(cand)) != 195) {
			fput(cand);
			return -EINVAL;
		}
		rm_filp = cand;
	} else if (plane0_size > dmabuf->size) {
		dma_buf_put(dmabuf);
		return -EINVAL;
	}

	backing = kzalloc(sizeof(*backing), GFP_KERNEL);
	if (!backing) {
		if (dmabuf)
			dma_buf_put(dmabuf);
		if (rm_filp)
			fput(rm_filp);
		return -ENOMEM;
	}
	backing->dmabuf = dmabuf;
	backing->rm_filp = rm_filp;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		if (dmabuf)
			dma_buf_put(dmabuf);
		if (rm_filp)
			fput(rm_filp);
		kfree(backing);
		return -EINVAL;
	}
	rm_device_id = dev->rm_device_id;
	rc = nv_rs_nvkms_surface_register((u64)(uintptr_t)f, device_handle, rm_device_id,
					  use_fd, plane0_fd, plane0_offset, plane0_pitch,
					  plane0_size, width, height, layout, format,
					  (u64)(uintptr_t)backing, &surface_handle);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc) {
		if (dmabuf)
			dma_buf_put(dmabuf);
		if (rm_filp)
			fput(rm_filp);
		kfree(backing);
		return rc;
	}

	if (copy_to_user((u8 __user *)(uintptr_t)p->address +
			     NV_RS_KMS_REGISTER_SURFACE_REPLY_OFFSET,
			 &surface_handle, sizeof(surface_handle))) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		nv_rs_nvkms_surface_unregister((u64)(uintptr_t)f, device_handle, surface_handle, 0);
		nv_rs_modeset_drain_reaped_backings_locked();
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EFAULT;
	}
	return 0;
}

static long nv_rs_modeset_unregister_surface(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 surface_handle;
		u8 skip_sync;
	} req;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_UNREGISTER_SURFACE_SIZE)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req.device_handle)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_surface_unregister((u64)(uintptr_t)f, req.device_handle,
					    req.surface_handle, req.skip_sync);
	if (rc == 0)
		nv_rs_modeset_drain_reaped_backings_locked();
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_grant_surface(struct nv_rs_modeset_file *f,
					const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 surface_handle;
		s32 fd;
	} req;
	u32 zero = 0;
	struct file *grant_filp;
	struct nv_rs_modeset_file *grant_f;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_GRANT_SURFACE_SIZE)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	if (req.fd < 0)
		return -EBADF;

	grant_filp = fget(req.fd);
	if (!grant_filp)
		return -EBADF;
	if (grant_filp->f_op != &nv_rs_modeset_fops || !grant_filp->private_data) {
		fput(grant_filp);
		return -EINVAL;
	}
	grant_f = grant_filp->private_data;
	/* Stock nvkms-api.h:2689-2693: grant fd must be fresh (never used for ioctl or prior grant). */
	if (atomic_cmpxchg(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH, NV_RS_FD_ROLE_GRANT) !=
	    NV_RS_FD_ROLE_FRESH) {
		fput(grant_filp);
		return -EINVAL;
	}

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req.device_handle)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
		fput(grant_filp);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_surface_grant((u64)(uintptr_t)f, req.device_handle, req.surface_handle,
				       (u64)(uintptr_t)grant_f);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc) {
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
		fput(grant_filp);
		return rc;
	}
	fput(grant_filp);

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_acquire_surface(struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_ioctl_params *p)
{
	s32 grant_fd = -1;
	struct file *grant_filp;
	struct nv_rs_modeset_file *grant_f;
	u32 rm_device_id = 0;
	u32 reply[2] = { 0, 0 }; /* deviceHandle, surfaceHandle */
	u32 i;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_ACQUIRE_SURFACE_SIZE)
		return -EINVAL;
	if (copy_from_user(&grant_fd, (const void __user *)(uintptr_t)p->address, sizeof(grant_fd)))
		return -EFAULT;
	if (grant_fd < 0)
		return -EBADF;

	grant_filp = fget(grant_fd);
	if (!grant_filp)
		return -EBADF;
	if (grant_filp->f_op != &nv_rs_modeset_fops || !grant_filp->private_data) {
		fput(grant_filp);
		return -EINVAL;
	}
	grant_f = grant_filp->private_data;

	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_surface_grant_rm_device((u64)(uintptr_t)grant_f, &rm_device_id);
	if (rc) {
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(grant_filp);
		return rc;
	}

	mutex_lock(&f->lock);
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (f->devices[i].in_use && f->devices[i].rm_device_id == rm_device_id) {
			reply[0] = f->devices[i].handle;
			break;
		}
	}
	if (reply[0] == 0) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(grant_filp);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_surface_acquire((u64)(uintptr_t)f, reply[0], rm_device_id,
					 (u64)(uintptr_t)grant_f, &reply[1]);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	fput(grant_filp);
	if (rc)
		return rc;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, reply, sizeof(reply))) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		nv_rs_nvkms_surface_release((u64)(uintptr_t)f, reply[0], reply[1]);
		nv_rs_modeset_drain_reaped_backings_locked();
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EFAULT;
	}
	return 0;
}

static long nv_rs_modeset_release_surface(struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* deviceHandle, surfaceHandle */
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_RELEASE_SURFACE_SIZE)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req[0])) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_surface_release((u64)(uintptr_t)f, req[0], req[1]);
	if (rc == 0)
		nv_rs_modeset_drain_reaped_backings_locked();
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_disp(struct nv_rs_modeset_file *f,
				     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* deviceHandle, dispHandle */
	struct nv_rs_kms_device_slot *dev;
	struct nv_rs_kms_device *kms_dev = NULL;
	struct nv_rs_kms_connector_info *conns = NULL;
	u32 num_conns = 0;
	u32 num_disps = 0;
	bool exists = false;
	u8 reply[164];
	u32 valid_dpys = 0;
	u32 boot_dpys = 0;
	u32 i;
	int rc;

	if (!p->address || p->size != 172u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (dev) {
		exists = true;
		num_disps = dev->num_disps;
		kms_dev = kms_dev_get(dev->kms_dev);
	}
	mutex_unlock(&f->lock);

	rc = nv_rs_nvkms_validate_query_disp(p->address, p->size, exists ? 1 : 0, req[1],
					     num_disps);
	if (rc) {
		if (kms_dev)
			kms_close_device(kms_dev);
		return rc;
	}

	conns = kcalloc(NV_RS_KMS_MAX_CONNECTORS, sizeof(*conns), GFP_KERNEL);
	if (!conns) {
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOMEM;
	}

	if (kms_dev) {
		int qrc = kms_query_connectors(kms_dev, conns, NV_RS_KMS_MAX_CONNECTORS, &num_conns);

		boot_dpys = kms_dev->boot_display_mask;
		kms_close_device(kms_dev);
		kms_dev = NULL;
		mutex_lock(&f->lock);
		dev = nv_rs_modeset_find_device_locked(f, req[0]);
		if (dev) {
			if (qrc == 0) {
				dev->num_conns = num_conns;
				dev->conns_valid = true;
				if (num_conns > 0)
					memcpy(dev->conns, conns, num_conns * sizeof(*conns));
			} else if (dev->conns_valid) {
				/* Keep previously cached connectors (including a confirmed empty
				 * result) on transient RM probe failure. */
				num_conns = dev->num_conns;
				if (num_conns > 0)
					memcpy(conns, dev->conns, num_conns * sizeof(*conns));
				qrc = 0;
			}
		}
		mutex_unlock(&f->lock);
		if (qrc != 0) {
			kfree(conns);
			return qrc;
		}
	}

	memset(reply, 0, sizeof(reply));
	if (num_conns > 16u)
		num_conns = 16u;
	for (i = 0; i < num_conns; i++) {
		u32 conn_h = i + 1u;

		valid_dpys |= conns[i].dpy_id;
		memcpy(reply + 0x14u + i * 4u, &conn_h, sizeof(conn_h));
	}
	kfree(conns);

	/* Exact 580 NvKmsQueryDispReply starting at +0x08 (164 bytes):
	 * +0x00 validDpys, +0x04 bootDpys, +0x08 muxDpys, +0x0c frameLockHandle,
	 * +0x10 numConnectors, +0x14 connectorHandles[16], +0x54 gpuString[80]. */
	memcpy(reply + 0x00u, &valid_dpys, 4);
	memcpy(reply + 0x04u, &boot_dpys, 4);
	memcpy(reply + 0x10u, &num_conns, 4);
	strscpy((char *)(reply + 0x54u), "NVIDIA Clean-Room KMS", 80);

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_framelock(const struct nv_rs_kms_ioctl_params *p)
{
	u32 fl_handle = 0;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(&fl_handle, (const void __user *)(uintptr_t)p->address, sizeof(fl_handle)))
		return -EFAULT;
	/* No Quadro Sync / framelock boards attached (numFrameLocks == 0). */
	return nv_rs_nvkms_validate_query_framelock(p->address, p->size, fl_handle, 0);
}

static long nv_rs_modeset_get_next_event(struct nv_rs_modeset_file *f,
					 const struct nv_rs_kms_ioctl_params *p)
{
	u8 reply[NV_RS_KMS_GET_NEXT_EVENT_REPLY_SIZE];
	struct nv_rs_kms_event_item ev;
	bool has_ev = false;
	int rc = nv_rs_nvkms_validate_get_next_event(p->address, p->size);

	if (rc)
		return rc;

	memset(reply, 0, sizeof(reply));
	mutex_lock(&f->lock);
	if (f->ev_head != smp_load_acquire(&f->ev_tail)) {
		ev = f->events[f->ev_head];
		WRITE_ONCE(f->ev_head, (f->ev_head + 1u) % NV_RS_KMS_EVENT_QUEUE_CAP);
		has_ev = true;
	}
	mutex_unlock(&f->lock);

	if (has_ev) {
		reply[0] = 1u; /* +0x08 valid = TRUE */
		memcpy(reply + 8u, &ev, sizeof(ev)); /* +0x10..+0x30 NvKmsEventData */
	}
	if (copy_to_user((u8 __user *)(uintptr_t)p->address +
			     NV_RS_KMS_GET_NEXT_EVENT_REPLY_OFFSET,
			 reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_declare_event_interest(struct nv_rs_modeset_file *f,
						 const struct nv_rs_kms_ioctl_params *p)
{
	u32 mask = 0;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_SIMPLE_8B_SIZE)
		return -EINVAL;
	if (copy_from_user(&mask, (const void __user *)(uintptr_t)p->address, sizeof(mask)))
		return -EFAULT;
	rc = nv_rs_nvkms_event_interest_ok(p->address, p->size, mask);
	if (rc)
		return rc;
	{
		unsigned long flags;

		spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
		f->event_interest_mask = mask;
		spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
	}
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_clear_unicast_event(const struct nv_rs_kms_ioctl_params *p)
{
	s32 event_fd = -1;
	u32 zero = 0;
	struct file *filp;
	struct nv_rs_modeset_file *ev_f;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_SIMPLE_8B_SIZE)
		return -EINVAL;
	if (copy_from_user(&event_fd, (const void __user *)(uintptr_t)p->address,
			   sizeof(event_fd)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_clear_unicast_event(p->address, p->size, event_fd);
	if (rc)
		return rc;
	filp = fget(event_fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	ev_f = filp->private_data;
	if (atomic_read(&ev_f->fd_role) != NV_RS_FD_ROLE_UNICAST_EVENT) {
		fput(filp);
		return -EINVAL;
	}
	mutex_lock(&ev_f->lock);
	ev_f->unicast_event_pending = false;
	mutex_unlock(&ev_f->lock);
	fput(filp);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_fbcon_disabled(struct nv_rs_modeset_file *f,
					 const struct nv_rs_kms_ioctl_params *p)
{
	u32 device_handle = 0;
	bool exists;

	if (!p->address || p->size != NV_RS_KMS_SIMPLE_8B_SIZE)
		return -EINVAL;
	if (copy_from_user(&device_handle, (const void __user *)(uintptr_t)p->address,
			   sizeof(device_handle)))
		return -EFAULT;
	mutex_lock(&f->lock);
	exists = nv_rs_modeset_find_device_locked(f, device_handle) != NULL;
	mutex_unlock(&f->lock);
	return nv_rs_nvkms_validate_fbcon_disabled_userspace(p->address, p->size, exists ? 1 : 0);
}

static long nv_rs_modeset_ownership(struct nv_rs_modeset_file *f,
				    const struct nv_rs_kms_ioctl_params *p,
				    bool grab)
{
	u32 device_handle = 0;
	u32 zero = 0;
	struct nv_rs_kms_device_slot *dev;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_SIMPLE_8B_SIZE)
		return -EINVAL;
	if (copy_from_user(&device_handle, (const void __user *)(uintptr_t)p->address,
			   sizeof(device_handle)))
		return -EFAULT;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}

	if (grab) {
		rc = nv_rs_nvkms_ownership_grab(dev->rm_device_id, (u64)(uintptr_t)f, device_handle);
		if (rc == 0)
			dev->has_ownership = true;
	} else {
		rc = nv_rs_nvkms_ownership_release(dev->rm_device_id, (u64)(uintptr_t)f, device_handle);
		if (rc == 0) {
			/* Stock ownership release frees swap groups allocated on this device. */
			nv_rs_nvkms_state_rel_dev((u64)(uintptr_t)f, device_handle);
			dev->has_ownership = false;
		}
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_alloc_swap_group(struct nv_rs_modeset_file *f,
					   const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[9] = { 0 }; /* deviceHandle + headMask[8] (36 bytes) */
	u32 sg_handle = 0;
	struct nv_rs_kms_device_slot *dev;
	int rc;

	/* 580.178.04 NvKmsAllocSwapGroupParams: 40 bytes (deviceHandle + headMask[8] + reply). */
	if (!p->address || p->size != NV_RS_KMS_ALLOC_SWAP_GROUP_SIZE)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (dev->num_disps == 0) {
		rc = nv_rs_nvkms_validate_alloc_swap_group(p->address, p->size, &req[1]);
		if (rc) {
			mutex_unlock(&f->lock);
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return rc;
		}
	}
	if (!nv_rs_modeset_is_owner_locked(f, dev)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EPERM;
	}
	rc = nv_rs_nvkms_sg_alloc((u64)(uintptr_t)f, req[0], dev->rm_device_id,
				  &req[1], dev->num_disps, dev->num_heads, &sg_handle);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address +
			     NV_RS_KMS_ALLOC_SWAP_GROUP_REPLY_OFFSET,
			 &sg_handle, sizeof(sg_handle))) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		(void)nv_rs_nvkms_sg_free((u64)(uintptr_t)f, req[0], sg_handle);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EFAULT;
	}
	return 0;
}

static long nv_rs_modeset_free_swap_group(struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 };
	u32 zero = 0;
	struct nv_rs_kms_device_slot *dev;
	int rc;

	if (!p->address || p->size != NV_RS_KMS_FREE_SWAP_GROUP_SIZE)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_free_swap_group(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (!nv_rs_modeset_is_owner_locked(f, dev)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EPERM;
	}
	rc = nv_rs_nvkms_sg_free((u64)(uintptr_t)f, req[0], req[1]);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address +
			     NV_RS_KMS_FREE_SWAP_GROUP_REPLY_OFFSET,
			 &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static bool nv_rs_modeset_get_device_info(struct nv_rs_modeset_file *f,
					  u32 device_handle,
					  u32 *out_rm_dev_id,
					  u32 *out_num_disps,
					  u32 *out_num_heads,
					  struct nv_rs_kms_device **out_kms_dev)
{
	struct nv_rs_kms_device_slot *dev;
	bool found = false;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (dev) {
		if (out_rm_dev_id)
			*out_rm_dev_id = dev->rm_device_id;
		if (out_num_disps)
			*out_num_disps = dev->num_disps;
		if (out_num_heads)
			*out_num_heads = dev->num_heads;
		if (out_kms_dev)
			*out_kms_dev = kms_dev_get(dev->kms_dev);
		found = true;
	}
	mutex_unlock(&f->lock);
	return found;
}

static bool nv_rs_modeset_find_conn_type(struct nv_rs_modeset_file *f,
					 u32 device_handle, u32 disp_handle,
					 u32 dpy_id, u32 *out_rm_dev_id,
					 u32 *out_conn_type)
{
	struct nv_rs_kms_device_slot *dev;
	bool found = false;
	u32 i;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (dev && disp_handle >= 1u && disp_handle <= dev->num_disps) {
		for (i = 0; i < dev->num_conns; i++) {
			if (dev->conns[i].dpy_id == dpy_id) {
				if (out_rm_dev_id)
					*out_rm_dev_id = dev->rm_device_id;
				if (out_conn_type)
					*out_conn_type = dev->conns[i].type;
				found = true;
				break;
			}
		}
	}
	mutex_unlock(&f->lock);
	return found;
}

static bool nv_rs_modeset_has_disp(struct nv_rs_modeset_file *f,
				   u32 device_handle, u32 disp_handle)
{
	struct nv_rs_kms_device_slot *dev;
	bool found = false;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (dev && disp_handle >= 1u && disp_handle <= dev->num_disps)
		found = true;
	mutex_unlock(&f->lock);
	return found;
}

static bool nv_rs_modeset_has_disp_head(struct nv_rs_modeset_file *f,
					u32 device_handle, u32 disp_handle, u32 head)
{
	struct nv_rs_kms_device_slot *dev;
	bool found = false;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, device_handle);
	if (dev && disp_handle >= 1u && disp_handle <= dev->num_disps &&
	    head < dev->num_heads)
		found = true;
	mutex_unlock(&f->lock);
	return found;
}

static long nv_rs_modeset_set_cursor_image(struct nv_rs_modeset_file *f,
					   const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* deviceHandle, dispHandle, head, surfaceHandle */
	int rc;

	if (!p->address || p->size != 52u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_cursor_image(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	if (req[3] != 0) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		if (!nv_rs_nvkms_surface_exists((u64)(uintptr_t)f, req[0], req[3])) {
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return -EINVAL;
		}
		mutex_unlock(&nv_rs_modeset_owner_lock);
	}
	{
		struct nv_rs_kms_device *kms_dev = NULL;
		u32 zero = 0;

		if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) ||
		    !kms_dev)
			return -ENODEV;
		mutex_lock(&nv_rs_kms_lock);
		if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready ||
		    !kms_dev->cursor_ready[req[2]]) {
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ENODEV;
		}
		if (req[3] == 0) {
			struct nv_rs_kms_head_commit c;
			void __iomem *core_ctrl = kms_dev->disp_bar0 + 0x000U;

			if (!kms_dev->core_pb.cpu_va ||
			    !nvdisp_pb_make_room(core_ctrl, &kms_dev->core_pb,
						 &kms_dev->core_put, 64U)) {
				mutex_unlock(&nv_rs_kms_lock);
				kms_close_device(kms_dev);
				return -EBUSY;
			}
			memset(&c, 0, sizeof(c));
			c.head = req[2];
			kms_hw_push_cursor_core(kms_dev, 0x2000U + req[2] * 0x400U, &c);
			nvdisp_pb_push1(&kms_dev->core_pb, &kms_dev->core_put,
					NVDISP_CORE_UPDATE, 0U);
			nvdisp_pb_kickoff(core_ctrl, kms_dev->core_put);
			kms_dev->heads[req[2]].cursor_surface_handle = 0;
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			if (copy_to_user((u8 __user *)(uintptr_t)p->address + 48u, &zero,
					 sizeof(zero)))
				return -EFAULT;
			return 0;
		}
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		return -ENODEV;
	}
}

static long nv_rs_modeset_move_cursor(struct nv_rs_modeset_file *f,
				      const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 disp_handle;
		u32 head;
		s16 x;
		s16 y;
	} req;
	struct nv_rs_kms_device_slot *dev;
	struct nv_rs_kms_device *kms_dev = NULL;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_move_cursor(p->address, p->size, req.device_handle,
					      req.disp_handle, req.head);
	if (rc)
		return rc;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req.device_handle);
	if (!dev || req.disp_handle < 1u || req.disp_handle > dev->num_disps ||
	    req.head >= dev->num_heads) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	/* Require exclusive display-control ownership before programming shared CursorImm MMIO. */
	if (!nv_rs_modeset_is_owner_locked(f, dev)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EPERM;
	}
	kms_dev = dev->kms_dev;
	if (!kms_dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EOPNOTSUPP;
	}
	mutex_lock(&nv_rs_kms_lock);
	if (kms_dev->disp_bar0 && kms_dev->cursor_ready[req.head] &&
	    kms_dev->caps.cursor_channel_class != 0) {
		void __iomem *cur_ctrl = kms_dev->disp_bar0 + 0x58000U +
					 req.head * NV_UDISP_CHANNEL_STRIDE;
		u32 pos = (((u32)(s32)req.y & 0xffffU) << 16) |
			  ((u32)(s32)req.x & 0xffffU);

		if (readl(cur_ctrl + 0x008U) >= 2U) {
			writel(pos, cur_ctrl + 0x208U);
			writel(0U, cur_ctrl + 0x200U);
			kms_dev->heads[req.head].cursor_x = req.x;
			kms_dev->heads[req.head].cursor_y = req.y;
			rc = 0;
		} else {
			rc = -EBUSY;
		}
	} else {
		rc = -EOPNOTSUPP;
	}
	mutex_unlock(&nv_rs_kms_lock);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_set_lut(struct nv_rs_modeset_file *f,
				  const struct nv_rs_kms_ioctl_params *p)
{
	u8 req_buf[68];
	u32 req[3] = { 0, 0, 0 };
	u32 in_surf = 0, out_surf = 0;
	u8 in_en = 0, out_en = 0;
	struct nv_rs_kms_device *kms_dev = NULL;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 72u)
		return -EINVAL;
	if (copy_from_user(req_buf, (const void __user *)(uintptr_t)p->address, sizeof(req_buf)))
		return -EFAULT;
	memcpy(req, req_buf, sizeof(req));
	rc = nv_rs_nvkms_validate_set_lut(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	/* NvKmsSetLutCommonParams starts at +0x0c: inputLut/outputLut surface handles & enable flags. */
	memcpy(&in_surf, req_buf + 12u, 4u);
	in_en = req_buf[24u];
	memcpy(&out_surf, req_buf + 40u, 4u);
	out_en = req_buf[52u];
	if (in_surf != 0 || out_surf != 0) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		if ((in_surf != 0 && !nv_rs_nvkms_surface_exists((u64)(uintptr_t)f, req[0], in_surf)) ||
		    (out_surf != 0 && !nv_rs_nvkms_surface_exists((u64)(uintptr_t)f, req[0], out_surf))) {
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return -EINVAL;
		}
		mutex_unlock(&nv_rs_modeset_owner_lock);
	}
	if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) || !kms_dev)
		return -ENODEV;
	mutex_lock(&nv_rs_kms_lock);
	if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready || !kms_dev->core_pb.cpu_va) {
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		return -ENODEV;
	}
	if (in_en != 0 || out_en != 0 || in_surf != 0 || out_surf != 0) {
		/* Active LUT surface DMA upload requires LUT ctxdma binding; do not report fake success. */
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		return -ENODEV;
	}
	{
		void __iomem *core_ctrl = kms_dev->disp_bar0 + 0x000U;

		if (!nvdisp_pb_make_room(core_ctrl, &kms_dev->core_pb,
					 &kms_dev->core_put, 8U)) {
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -EBUSY;
		}
		nvdisp_pb_push1(&kms_dev->core_pb, &kms_dev->core_put,
				NVDISP_CORE_UPDATE, 0U);
		nvdisp_pb_kickoff(core_ctrl, kms_dev->core_put);
		kms_dev->heads[req[2]].lut_seq++;
	}
	mutex_unlock(&nv_rs_kms_lock);
	kms_close_device(kms_dev);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 68u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_check_lut_notifier(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	struct nv_rs_kms_device *kms_dev = NULL;
	u8 done = 0;
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_check_lut_notifier(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) || !kms_dev)
		return -ENODEV;
	mutex_lock(&nv_rs_kms_lock);
	if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready) {
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		return -ENODEV;
	}
	done = (readl(kms_dev->disp_bar0 + 0x000U) == readl(kms_dev->disp_bar0 + 0x004U)) ? 1u : 0u;
	mutex_unlock(&nv_rs_kms_lock);
	kms_close_device(kms_dev);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &done, sizeof(done)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_idle_base_channel(struct nv_rs_modeset_file *f,
					    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, dispHandle, headMask */
	struct nv_rs_kms_device *kms_dev = NULL;
	u32 head, zero = 0;
	int rc;

	if (!p->address || p->size != 36u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_idle_base_channel(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) || !kms_dev)
		return -ENODEV;
	mutex_lock(&nv_rs_kms_lock);
	if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready) {
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		return -ENODEV;
	}
	for (head = 0; head < kms_dev->num_heads && head < NV_RS_KMS_MAX_HEADS; head++) {
		void __iomem *win_ctrl;
		int tries;

		if (!(req[2] & BIT(head)))
			continue;
		win_ctrl = kms_dev->disp_bar0 + 0x10000U + head * NV_UDISP_CHANNEL_STRIDE;
		for (tries = 0; tries < 500; tries++) {
			if (readl(win_ctrl + 0x000U) == readl(win_ctrl + 0x004U))
				break;
			udelay(100);
		}
		if (tries >= 500) {
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ETIMEDOUT;
		}
	}
	mutex_unlock(&nv_rs_kms_lock);
	kms_close_device(kms_dev);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 32u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_declare_dynamic_dpy_interest(struct nv_rs_modeset_file *f,
						       const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* deviceHandle, dispHandle, dpyId, interest */
	struct nv_rs_kms_device_slot *dev;
	u32 zero = 0;
	unsigned long flags;
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_declare_dynamic_dpy_interest(p->address, p->size,
							       req[0], req[1], req[2]);
	if (rc)
		return rc;
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev || req[1] < 1u || req[1] > dev->num_disps) {
		mutex_unlock(&f->lock);
		return -EINVAL;
	}
	spin_lock_irqsave(&nv_rs_modeset_files_lock, flags);
	if (req[3] != 0u)
		dev->dynamic_dpy_interest_mask |= req[2];
	else
		dev->dynamic_dpy_interest_mask &= ~req[2];
	spin_unlock_irqrestore(&nv_rs_modeset_files_lock, flags);
	mutex_unlock(&f->lock);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_grant_permissions(struct nv_rs_modeset_file *f,
					    const struct nv_rs_kms_ioctl_params *p)
{
	/* Exact 580 NvKmsGrantPermissionsRequest (140 B):
	 * +0x00 s32 fd, +0x04 u32 deviceHandle, +0x08 NvKmsPermissions { u32 type, u8 payload[128] }. */
	u8 req_buf[140];
	s32 grant_fd = -1;
	u32 dev_handle = 0, perm_type = 0;
	u32 zero = 0;
	struct file *filp;
	struct nv_rs_modeset_file *grant_f;
	struct nv_rs_kms_device_slot *dev;
	bool authorized = false;
	int rc;

	if (!p->address || p->size != 144u)
		return -EINVAL;
	if (copy_from_user(req_buf, (const void __user *)(uintptr_t)p->address, sizeof(req_buf)))
		return -EFAULT;
	memcpy(&grant_fd, req_buf + 0x00, 4);
	memcpy(&dev_handle, req_buf + 0x04, 4);
	memcpy(&perm_type, req_buf + 0x08, 4);
	rc = nv_rs_nvkms_validate_grant_permissions(p->address, p->size, dev_handle,
						    grant_fd, perm_type);
	if (rc)
		return rc;
	filp = fget(grant_fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	grant_f = filp->private_data;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, dev_handle);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EINVAL;
	}
	/* Enforce stock 580 issuer authority: device owner may grant FLIPPING/MODESET/SUB_OWNER;
	 * SUB_OWNER may grant FLIPPING/MODESET; unauthorized clients receive -EPERM. */
	if (nv_rs_modeset_is_owner_locked(f, dev))
		authorized = true;
	else if ((perm_type == 1u || perm_type == 2u) &&
		 nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 3u /* SUB_OWNER */))
		authorized = true;
	if (!authorized) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EPERM;
	}
	if (atomic_cmpxchg(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH, NV_RS_FD_ROLE_RESERVING) !=
	    NV_RS_FD_ROLE_FRESH) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EINVAL;
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);

	/* Write the 4-byte zero reply BEFORE publishing the grant so a reply fault leaves
	 * zero grant published and restores grant_f to NV_RS_FD_ROLE_FRESH for retry. */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 140u, &zero, sizeof(zero))) {
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
		fput(filp);
		return -EFAULT;
	}

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, dev_handle);
	authorized = false;
	if (dev) {
		if (nv_rs_modeset_is_owner_locked(f, dev))
			authorized = true;
		else if ((perm_type == 1u || perm_type == 2u) &&
			 nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 3u))
			authorized = true;
	}
	if (!dev) {
		rc = -EINVAL;
	} else if (!authorized) {
		rc = -EPERM;
	} else {
		rc = nv_rs_nvkms_perm_grant((u64)(uintptr_t)f, dev_handle, dev->rm_device_id,
					    (u64)(uintptr_t)grant_f, perm_type, req_buf + 0x0c);
	}
	if (rc == 0)
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_GRANT_PERM);
	else
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	fput(filp);
	return rc;
}

static long nv_rs_modeset_acquire_permissions(struct nv_rs_modeset_file *f,
					      const struct nv_rs_kms_ioctl_params *p)
{
	s32 grant_fd = -1;
	struct file *filp;
	struct nv_rs_modeset_file *grant_f;
	u32 rm_device_id = 0;
	u32 dev_handle = 0;
	u32 perm_type = 0;
	u64 pending_token = 0;
	u8 reply[136]; /* +0 deviceHandle, +4 NvKmsPermissions { type(4), payload[128] } */
	u32 i;
	int rc;

	if (!p->address || p->size != 140u)
		return -EINVAL;
	if (copy_from_user(&grant_fd, (const void __user *)(uintptr_t)p->address,
			   sizeof(grant_fd)))
		return -EFAULT;
	if (grant_fd < 0)
		return -EBADF;
	filp = fget(grant_fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	grant_f = filp->private_data;
	if (atomic_read(&grant_f->fd_role) != NV_RS_FD_ROLE_GRANT_PERM) {
		fput(filp);
		return -EINVAL;
	}

	memset(reply, 0, sizeof(reply));
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_perm_grant_rm_dev((u64)(uintptr_t)grant_f, &rm_device_id);
	if (rc) {
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return rc;
	}
	mutex_lock(&f->lock);
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (f->devices[i].in_use && f->devices[i].rm_device_id == rm_device_id) {
			dev_handle = f->devices[i].handle;
			break;
		}
	}
	if (dev_handle == 0) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_validate_acquire_permissions(p->address, p->size, dev_handle, grant_fd);
	if (rc == 0) {
		rc = nv_rs_nvkms_perm_acquire((u64)(uintptr_t)f, dev_handle, rm_device_id,
					      (u64)(uintptr_t)grant_f,
					      &perm_type, reply + 8u, &pending_token);
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc) {
		fput(filp);
		return rc;
	}

	memcpy(reply + 0u, &dev_handle, 4);
	memcpy(reply + 4u, &perm_type, 4);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, reply, sizeof(reply))) {
		/* Un-reserve the held grant slot and remove acquisition so retry succeeds. */
		mutex_lock(&nv_rs_modeset_owner_lock);
		nv_rs_nvkms_perm_rollback((u64)(uintptr_t)f, dev_handle,
					  (u64)(uintptr_t)grant_f, pending_token);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EFAULT;
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	nv_rs_nvkms_perm_commit((u64)(uintptr_t)grant_f, pending_token);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	fput(filp);
	return 0;
}

static long nv_rs_modeset_revoke_permissions(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	/* Exact 580 NvKmsRevokePermissionsRequest (140 B):
	 * +0x00 deviceHandle, +0x04 typeMask, +0x08 NvKmsPermissions { type(4), payload[128] }. */
	u8 req_buf[140];
	u32 dev_handle = 0, type_mask = 0, perm_type = 0;
	u32 zero = 0;
	struct nv_rs_kms_device_slot *dev;
	int rc;

	if (!p->address || p->size != 144u)
		return -EINVAL;
	if (copy_from_user(req_buf, (const void __user *)(uintptr_t)p->address, sizeof(req_buf)))
		return -EFAULT;
	memcpy(&dev_handle, req_buf + 0x00, 4);
	memcpy(&type_mask, req_buf + 0x04, 4);
	memcpy(&perm_type, req_buf + 0x08, 4);
	rc = nv_rs_nvkms_validate_revoke_permissions(p->address, p->size, dev_handle, type_mask);
	if (rc)
		return rc;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, dev_handle);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (type_mask == 0) {
		rc = nv_rs_nvkms_perm_revoke_expl((u64)(uintptr_t)f, dev->rm_device_id,
						  perm_type, req_buf + 0x0c);
	} else {
		/* Non-zero typeMask selects permission types only; ignore unused explicit payload. */
		rc = nv_rs_nvkms_perm_revoke((u64)(uintptr_t)f, dev->rm_device_id,
					     type_mask, 0u);
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 140u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_dpy_crc32(struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, dispHandle, head (0..=3) */
	struct nv_rs_kms_device *kms_dev = NULL;
	u32 comp_crc = 0, rg_crc = 0, out_crc = 0;
	u8 reply[24];
	int rc, crc_rc = -EOPNOTSUPP;

	if (!p->address || p->size != 36u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_query_dpy_crc32(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	if (nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) && kms_dev) {
		crc_rc = kms_get_crc32(kms_dev, req[2], &comp_crc, &rg_crc, &out_crc);
		kms_close_device(kms_dev);
	}

	/* Exact 580 reply at +0x0c (24 bytes): 3x { u32 value; u8 supported; u8 pad[3]; }.
	 * Only mark sources supported when backed by actual hardware CRC readout. */
	memset(reply, 0, sizeof(reply));
	if (crc_rc == 0) {
		memcpy(reply + 0u, &comp_crc, 4);
		reply[4] = 1u;
		memcpy(reply + 8u, &rg_crc, 4);
		reply[12] = 1u;
		memcpy(reply + 16u, &out_crc, 4);
		reply[20] = 1u;
	}
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_join_swap_group(struct nv_rs_modeset_file *f,
					  const struct nv_rs_kms_ioctl_params *p)
{
	/* Stock 580 NvKmsJoinSwapGroupRequest: +0x00 u32 numMembers,
	 * +0x04 member[128], each 20 B: deviceHandle, swapGroupHandle, fifoHandle, fd, specified. */
	u8 *buf;
	u8 newly_added[128];
	u32 num_members = 0, i, j;
	u32 zero = 0;
	int rc = 0;

	if (!p->address || p->size != 2568u)
		return -EINVAL;
	memset(newly_added, 0, sizeof(newly_added));
	buf = kzalloc(2564u, GFP_KERNEL);
	if (!buf)
		return -ENOMEM;
	if (copy_from_user(buf, (const void __user *)(uintptr_t)p->address, 2564u)) {
		kfree(buf);
		return -EFAULT;
	}
	memcpy(&num_members, buf, 4u);
	if (num_members == 0 || num_members > 128u) {
		kfree(buf);
		return -EINVAL;
	}
	/* Validate all declared members before mutating registry state. */
	for (i = 0; i < num_members; i++) {
		u32 m_dev = 0, m_sg = 0, m_fifo = 0;
		const u8 *mp = buf + 4u + i * 20u;

		memcpy(&m_dev, mp + 0u, 4u);
		memcpy(&m_sg, mp + 4u, 4u);
		memcpy(&m_fifo, mp + 8u, 4u);
		rc = nv_rs_nvkms_validate_join_swap_group(p->address, p->size, m_dev, m_sg);
		if (rc || m_fifo == 0) {
			kfree(buf);
			return rc ? rc : -EINVAL;
		}
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	for (i = 0; i < num_members; i++) {
		u32 m_dev = 0, m_sg = 0, m_fifo = 0;
		const u8 *mp = buf + 4u + i * 20u;

		memcpy(&m_dev, mp + 0u, 4u);
		memcpy(&m_sg, mp + 4u, 4u);
		memcpy(&m_fifo, mp + 8u, 4u);
		rc = nv_rs_nvkms_sg_join((u64)(uintptr_t)f, m_dev, m_sg, m_fifo);
		if (rc < 0) {
			for (j = 0; j < i; j++) {
				u32 r_dev = 0, r_sg = 0, r_fifo = 0;
				const u8 *rp = buf + 4u + j * 20u;

				if (!newly_added[j])
					continue;
				memcpy(&r_dev, rp + 0u, 4u);
				memcpy(&r_sg, rp + 4u, 4u);
				memcpy(&r_fifo, rp + 8u, 4u);
				(void)nv_rs_nvkms_sg_leave((u64)(uintptr_t)f, r_dev, r_sg, r_fifo);
			}
			break;
		}
		newly_added[i] = (rc == 0) ? 1u : 0u;
		rc = 0;
	}
	mutex_unlock(&nv_rs_modeset_owner_lock);
	kfree(buf);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 2564u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_leave_swap_group(struct nv_rs_modeset_file *f,
					   const struct nv_rs_kms_ioctl_params *p)
{
	/* Stock 580 NvKmsLeaveSwapGroupRequest: +0x00 u32 numMembers,
	 * +0x04 member[128], each 8 B: deviceHandle, deferredRequestFifoHandle. */
	u8 *buf;
	u32 num_members = 0, i;
	u32 zero = 0;
	int rc = 0;

	if (!p->address || p->size != 1032u)
		return -EINVAL;
	buf = kzalloc(1028u, GFP_KERNEL);
	if (!buf)
		return -ENOMEM;
	if (copy_from_user(buf, (const void __user *)(uintptr_t)p->address, 1028u)) {
		kfree(buf);
		return -EFAULT;
	}
	memcpy(&num_members, buf, 4u);
	if (num_members == 0 || num_members > 128u) {
		kfree(buf);
		return -EINVAL;
	}
	for (i = 0; i < num_members; i++) {
		u32 m_dev = 0, m_fifo = 0;
		const u8 *mp = buf + 4u + i * 8u;

		memcpy(&m_dev, mp + 0u, 4u);
		memcpy(&m_fifo, mp + 4u, 4u);
		rc = nv_rs_nvkms_validate_leave_swap_group(p->address, p->size, m_dev, m_fifo);
		if (rc) {
			kfree(buf);
			return rc;
		}
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	for (i = 0; i < num_members; i++) {
		u32 m_dev = 0, m_fifo = 0;
		const u8 *mp = buf + 4u + i * 8u;

		memcpy(&m_dev, mp + 0u, 4u);
		memcpy(&m_fifo, mp + 4u, 4u);
		/* Resolve recorded swap-group membership by FIFO handle (handle=0). */
		rc = nv_rs_nvkms_sg_leave((u64)(uintptr_t)f, m_dev, 0u, m_fifo);
		if (rc)
			break;
	}
	mutex_unlock(&nv_rs_modeset_owner_lock);
	kfree(buf);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 1028u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_set_swap_group_clip_list(struct nv_rs_modeset_file *f,
						   const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, swapGroupHandle, nClipRects */
	struct nv_rs_kms_device_slot *dev;
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_swap_group_clip_list(p->address, p->size,
							   req[0], req[1], req[2]);
	if (rc)
		return rc;
	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (!nv_rs_modeset_is_owner_locked(f, dev)) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EPERM;
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	/* Requires active hardware swap-group scanout channels. */
	return -ENODEV;
}

static long nv_rs_modeset_enable_vblank_sync_object(struct nv_rs_modeset_file *f,
						    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, dispHandle, head */
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_enable_vblank_sync_object(p->address, p->size,
							    req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	/* Tegra/host1x vblank syncpt hardware is absent on discrete PCIe GPUs. */
	return -ENODEV;
}

static long nv_rs_modeset_disable_vblank_sync_object(struct nv_rs_modeset_file *f,
						     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* deviceHandle, dispHandle, head, handle */
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_disable_vblank_sync_object(p->address, p->size,
							     req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_notify_vblank(struct nv_rs_modeset_file *f,
					const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* deviceHandle, dispHandle, head, eventFd */
	struct nv_rs_kms_device *kms_dev = NULL;
	struct nv_rs_kms_device_slot *dev;
	struct file *filp = NULL;
	struct nv_rs_modeset_file *ev_f = NULL;
	struct nv_rs_vblank_waiter *waiter = NULL;
	u32 zero = 0;
	s32 ev_fd;
	int rc, role;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_notify_vblank(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;

	ev_fd = (s32)req[3];
	if (ev_fd < 0)
		return -EBADF;
	filp = fget(ev_fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	ev_f = filp->private_data;
	role = atomic_read(&ev_f->fd_role);
	if (role != NV_RS_FD_ROLE_FRESH && role != NV_RS_FD_ROLE_UNICAST_EVENT) {
		fput(filp);
		return -EINVAL;
	}

	if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, &kms_dev) || !kms_dev) {
		fput(filp);
		return -EINVAL;
	}

	waiter = kzalloc(sizeof(*waiter), GFP_KERNEL);
	if (!waiter) {
		kms_close_device(kms_dev);
		fput(filp);
		return -ENOMEM;
	}
	waiter->owner_file = f;
	waiter->owner_device_handle = req[0];
	waiter->ev_filp = filp;

	/* Write the zero reply before mutating ev_f->fd_role or linking the waiter so a
	 * fault here leaves zero side effects and cannot clobber concurrent registrations. */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &zero, sizeof(zero))) {
		kfree(waiter);
		kms_close_device(kms_dev);
		fput(filp);
		return -EFAULT;
	}

	/* Follow lock order (f->lock -> nv_rs_kms_lock) and revalidate the device slot so
	 * concurrent FREE_DEVICE either removes our linked waiter or causes us to reject. */
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev || dev->kms_dev != kms_dev || req[1] < 1u || req[1] > dev->num_disps ||
	    req[2] >= dev->num_heads) {
		mutex_unlock(&f->lock);
		kfree(waiter);
		kms_close_device(kms_dev);
		fput(filp);
		return -EINVAL;
	}
	/* Reject physical-display NOTIFY_VBLANK when the head has no registered HW IRQ
	 * callback so the caller never blocks forever waiting on an unregistered IRQ. */
	if (kms_dev->has_physical_connectors && kms_dev->heads[req[2]].vblank_irq_slot < 0) {
		mutex_unlock(&f->lock);
		kfree(waiter);
		kms_close_device(kms_dev);
		fput(filp);
		return -EOPNOTSUPP;
	}
	role = atomic_cmpxchg(&ev_f->fd_role,
			      NV_RS_FD_ROLE_FRESH,
			      NV_RS_FD_ROLE_UNICAST_EVENT);
	if (role != NV_RS_FD_ROLE_FRESH && role != NV_RS_FD_ROLE_UNICAST_EVENT) {
		mutex_unlock(&f->lock);
		kfree(waiter);
		kms_close_device(kms_dev);
		fput(filp);
		return -EINVAL;
	}
	mutex_lock(&nv_rs_kms_lock);
	{
		struct nv_rs_kms_head_state *hs = &kms_dev->heads[req[2]];
		unsigned long flags;

		waiter->is_hw = kms_dev->has_physical_connectors;
		waiter->arm_seq = (u64)atomic64_read(&hs->hw_vblank_seq);
		list_add_tail(&waiter->link, &hs->vblank_waiters);
		spin_lock_irqsave(&hs->vblank_work_lock, flags);
		atomic_inc(&hs->vblank_waiters_count);
		smp_mb__after_atomic();
		/* On physical displays, real HW vblank IRQs wake vblank_work via kms_vblank_irq_trampoline;
		 * re-check hw_vblank_seq after publishing the waiter so an IRQ racing between arm_seq
		 * and vblank_waiters_count still delivers promptly. */
		if (kms_dev->has_physical_connectors) {
			if ((u64)atomic64_read(&hs->hw_vblank_seq) > waiter->arm_seq &&
			    nv_rs_kms_wq)
				queue_delayed_work(nv_rs_kms_wq, &hs->vblank_work, 0);
		} else if (nv_rs_kms_wq) {
			queue_delayed_work(nv_rs_kms_wq, &hs->vblank_work,
					   kms_vblank_delay_jiffies(hs));
		}
		spin_unlock_irqrestore(&hs->vblank_work_lock, flags);
	}
	mutex_unlock(&nv_rs_kms_lock);
	mutex_unlock(&f->lock);
	kms_close_device(kms_dev);
	return 0;
}

struct nv_rs_connector_class {
	u32 type;
	u32 signal;
	const char *name;
};

static struct nv_rs_connector_class nv_rs_connector_class(u32 type)
{
	/* NvKmsConnectorType and NvKmsConnectorSignalFormat from nvkms-api-types.h. */
	switch (type) {
	case NV_RS_KMS_CONN_DP:
	case NV_RS_KMS_CONN_EDP:
		return (struct nv_rs_connector_class){ 0, 3, "DP" };
	case NV_RS_KMS_CONN_VGA:
		return (struct nv_rs_connector_class){ 1, 0, "VGA" };
	case NV_RS_KMS_CONN_DVI:
		return (struct nv_rs_connector_class){ 3, 2, "DVI-D" };
	case NV_RS_KMS_CONN_HDMI:
		return (struct nv_rs_connector_class){ 6, 2, "HDMI" };
	default:
		return (struct nv_rs_connector_class){ 10, 5, "Unknown" };
	}
}

static u32 nv_rs_connector_group(u32 type, bool legacy)
{
	u32 connector_type = nv_rs_connector_class(type).type;

	/* The legacy namespace numbers CRT and DFP connectors independently. */
	return legacy ? (connector_type == 1) : connector_type;
}

static u32 nv_rs_connector_index(const struct nv_rs_kms_device_slot *dev, u32 index, bool legacy)
{
	const struct nv_rs_kms_connector_info *target = &dev->conns[index];
	u32 group = nv_rs_connector_group(target->type, legacy);
	u32 i, j, ordinal = 0;

	for (i = 0; i < index; i++) {
		const struct nv_rs_kms_connector_info *ci = &dev->conns[i];

		if (nv_rs_connector_group(ci->type, legacy) != group)
			continue;
		if (ci->physical_index != U32_MAX) {
			if (ci->physical_index == target->physical_index)
				break;
			/* Count only the first display ID on this port within the group. */
			for (j = 0; j < i; j++)
				if (dev->conns[j].physical_index == ci->physical_index &&
				    nv_rs_connector_group(dev->conns[j].type, legacy) == group)
					break;
			if (j != i)
				continue;
		}
		ordinal++;
	}
	return ordinal;
}

static long nv_rs_modeset_query_connector_static_data(struct nv_rs_modeset_file *f,
						      const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, dispHandle, connectorHandle (1-based) */
	struct nv_rs_kms_device_slot *dev;
	struct nv_rs_kms_connector_info ci;
	bool found = false;
	u8 reply[32];
	struct nv_rs_connector_class cls;
	u32 type_index = 0, legacy_index = 0;
	int rc;

	if (!p->address || p->size != 44u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_query_connector_static_data(p->address, p->size,
							      req[0], req[1], req[2]);
	if (rc)
		return rc;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (dev && req[1] >= 1u && req[1] <= dev->num_disps &&
	    req[2] >= 1u && req[2] <= dev->num_conns) {
		ci = dev->conns[req[2] - 1u];
		type_index = nv_rs_connector_index(dev, req[2] - 1u, false);
		legacy_index = nv_rs_connector_index(dev, req[2] - 1u, true);
		if (ci.physical_index == U32_MAX)
			ci.physical_index = req[2] - 1u; /* Public fallback for this handle. */
		found = true;
	}
	mutex_unlock(&f->lock);
	if (!found)
		return -EINVAL;

	cls = nv_rs_connector_class(ci.type);

	/* Exact 580 NvKmsQueryConnectorStaticDataReply at +0x0c (32 bytes):
	 * dpyId(+0), isDP(+4), isLvds(+5), locationOnChip(+6), legacyTypeIndex(+8),
	 * type(+12), typeIndex(+16), signalFormat(+20), physicalIndex(+24),
	 * physicalLocation(+28). Internal eDP is DP (isDP=1, isLvds=0). */
	memset(reply, 0, sizeof(reply));
	memcpy(reply + 0u, &ci.dpy_id, 4);
	reply[4] = (ci.type == NV_RS_KMS_CONN_DP || ci.type == NV_RS_KMS_CONN_EDP) ? 1u : 0u;
	reply[5] = 0u; /* isLvds: false for DP/eDP/HDMI/DVI/VGA */
	reply[6] = 1u; /* locationOnChip */
	memcpy(reply + 8u, &legacy_index, 4);        /* legacyTypeIndex */
	memcpy(reply + 12u, &cls.type, 4);         /* type */
	memcpy(reply + 16u, &type_index, 4);         /* typeIndex */
	memcpy(reply + 20u, &cls.signal, 4);        /* signalFormat */
	memcpy(reply + 24u, &ci.physical_index, 4); /* physicalIndex */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_connector_dynamic_data(struct nv_rs_modeset_file *f,
						       const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	struct nv_rs_kms_device_slot *dev;
	bool found = false;
	u8 reply[8];
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_query_connector_dynamic_data(p->address, p->size,
							       req[0], req[1], req[2]);
	if (rc)
		return rc;
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (dev && req[1] >= 1u && req[1] <= dev->num_disps &&
	    req[2] >= 1u && req[2] <= dev->num_conns)
		found = true;
	mutex_unlock(&f->lock);
	if (!found)
		return -EINVAL;

	memset(reply, 0, sizeof(reply));
	reply[0] = 1u; /* detectComplete = TRUE */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_dpy_static_data(struct nv_rs_modeset_file *f,
						const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, dispHandle, dpyId */
	struct nv_rs_kms_device_slot *dev;
	/* Stock NvKmsQueryDpyStaticDataReply (nvkms-api.h). */
	struct {
		u32 connector_handle;
		u32 type;
		char dp_address[64];
		u8 mobile_internal;
		u8 is_dp_mst;
		u32 head_mask;
	} reply = { 0 };
	u32 i;
	int rc;

	static_assert(sizeof(reply) == 80);
	if (!p->address || p->size != 92u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_query_dpy_static_data(p->address, p->size,
							req[0], req[1], req[2]);
	if (rc)
		return rc;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (dev && req[1] >= 1u && req[1] <= dev->num_disps) {
		for (i = 0; i < dev->num_conns; i++) {
			const struct nv_rs_kms_connector_info *ci = &dev->conns[i];

			if (ci->dpy_id == req[2]) {
				reply.connector_handle = i + 1u;
				reply.type = ci->display_type;
				reply.mobile_internal = ci->internal;
				reply.is_dp_mst = ci->is_dp_mst;
				reply.head_mask = ci->possible_heads;
				break;
			}
		}
	}
	mutex_unlock(&f->lock);
	if (!reply.connector_handle)
		return -EINVAL;

	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_query_dpy_dynamic_data(struct nv_rs_modeset_file *f,
						 const struct nv_rs_kms_ioctl_params *p)
{
	u8 req_hdr[22];
	u32 dev_h, disp_h, dpy_id;
	u8 force_conn, force_disconn, override_edid, ignore_edid;
	u16 ov_edid_len = 0;
	struct nv_rs_kms_device_slot *dev;
	struct nv_rs_kms_device *kms_dev = NULL;
	struct nv_rs_kms_connector_info ci;
	bool found = false;
	u8 *edid_buf = NULL;
	u8 *reply = NULL;
	u32 edid_len = 0;
	u32 max_pclk_khz = 1620000u; /* 1.62 GHz display max pixel clock */
	u8 connected;
	u8 monitor_name[14] = { 0 }; /* E-EDID monitor name is at most 13 bytes. */
	u32 type_index = 0;
	struct nv_rs_connector_class cls;
	u32 i;
	int rc;

	if (!p->address || p->size != 37160u)
		return -EINVAL;
	if (copy_from_user(req_hdr, (const void __user *)(uintptr_t)p->address, sizeof(req_hdr)))
		return -EFAULT;
	memcpy(&dev_h, req_hdr + 0u, 4);
	memcpy(&disp_h, req_hdr + 4u, 4);
	memcpy(&dpy_id, req_hdr + 8u, 4);
	force_conn = req_hdr[12];
	force_disconn = req_hdr[13];
	override_edid = req_hdr[14];
	ignore_edid = req_hdr[15];
	memcpy(&ov_edid_len, req_hdr + 20u, sizeof(ov_edid_len));

	rc = nv_rs_nvkms_validate_query_dpy_dynamic_data(p->address, p->size,
							 dev_h, disp_h, dpy_id);
	if (rc)
		return rc;
	if (override_edid && (ov_edid_len < 128u || ov_edid_len > 2048u))
		return -EINVAL;

	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, dev_h);
	if (dev && disp_h >= 1u && disp_h <= dev->num_disps) {
		kms_dev = kms_dev_get(dev->kms_dev);
		for (i = 0; i < dev->num_conns; i++) {
			if (dev->conns[i].dpy_id == dpy_id) {
				ci = dev->conns[i];
				type_index = nv_rs_connector_index(dev, i, false);
				found = true;
				break;
			}
		}
	}
	mutex_unlock(&f->lock);
	if (!found) {
		if (kms_dev)
			kms_close_device(kms_dev);
		return -EINVAL;
	}

	edid_buf = kzalloc(NV_RS_KMS_EDID_MAX_BYTES, GFP_KERNEL);
	if (!edid_buf) {
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOMEM;
	}
	reply = kvzalloc(0x8910u, GFP_KERNEL);
	if (!reply) {
		kfree(edid_buf);
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOMEM;
	}

	connected = ci.connected ? 1u : 0u;
	if (force_conn)
		connected = 1u;
	if (force_disconn)
		connected = 0u;

	if (connected) {
		if (ignore_edid) {
			edid_len = 0;
		} else if (override_edid) {
			if (copy_from_user(edid_buf,
					   (const u8 __user *)(uintptr_t)p->address + 22u,
					   ov_edid_len)) {
				kvfree(reply);
				kfree(edid_buf);
				if (kms_dev)
					kms_close_device(kms_dev);
				return -EFAULT;
			}
			edid_len = ov_edid_len;
		} else if (kms_dev) {
			(void)kms_get_edid(kms_dev, dpy_id, edid_buf,
					   NV_RS_KMS_EDID_MAX_BYTES, &edid_len);
		}
	}
	if (kms_dev) {
		kms_close_device(kms_dev);
		kms_dev = NULL;
	}

	/* Exact 580 NvKmsQueryDpyDynamicDataReply starting at +0x818 (0x8910 bytes):
	 * reply+0x000 name[128], reply+0x080 maxPixelClockKHz(u32), reply+0x084 connected(u8),
	 * reply+0x086 physicalDimensions{heightInCM,widthInCM},
	 * reply+0x0ce edid.bufferSize(u16), reply+0x0d0 edid.valid(u8), reply+0x0d1 edid.buffer[]. */
	if (edid_len >= 128u && edid_len <= 2048u) {
		static const u8 edid_hdr[8] = { 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00 };
		u8 csum = 0;
		u32 b;
		bool base_valid = (memcmp(edid_buf, edid_hdr, sizeof(edid_hdr)) == 0);

		for (b = 0; b < 128u && base_valid; b++)
			csum += edid_buf[b];
		if (base_valid && csum == 0u) {
			u16 bsz = (u16)edid_len;

			(void)nv_rs_nvkms_edid_name(edid_buf, edid_len, monitor_name,
						    sizeof(monitor_name));
			reply[0x086u] = edid_buf[22]; /* heightInCM */
			reply[0x087u] = edid_buf[21]; /* widthInCM */
			memcpy(reply + 0x0ceu, &bsz, sizeof(bsz));
			reply[0x0d0u] = 1u; /* edid.valid */
			memcpy(reply + 0x0d1u, edid_buf, edid_len);
		}
	}
	cls = nv_rs_connector_class(ci.type);
	if (monitor_name[0])
		snprintf((char *)reply, 128, "%s (%s-%u)", monitor_name, cls.name, type_index);
	else
		snprintf((char *)reply, 128, "%s-%u", cls.name, type_index);
	memcpy(reply + 0x080u, &max_pclk_khz, sizeof(max_pclk_khz));
	reply[0x084u] = connected;
	/* E-EDID 1.4 Table 3.12 requires both values for a physical size. */
	if (!reply[0x086u] || !reply[0x087u])
		memset(reply + 0x086u, 0, 2);

	rc = copy_to_user((u8 __user *)(uintptr_t)p->address + 0x818u, reply, 0x8910u) ? -EFAULT : 0;
	kvfree(reply);
	kfree(edid_buf);
	return rc;
}

/* Validate stock 580 NvKmsModeValidationParams (176 bytes at req+12) against a candidate timing.
 * Returns true if the mode satisfies all supplied constraints, false otherwise. */
static bool nv_rs_frequency_in_ranges(const u8 *ranges, u64 frequency)
{
	u32 count, i;

	memcpy(&count, ranges + 4u, sizeof(count));
	if (!count)
		return true;
	if (count > 8u)
		return false;
	for (i = 0; i < count; i++) {
		u32 high, low;

		memcpy(&high, ranges + 8u + i * 8u, sizeof(high));
		memcpy(&low, ranges + 12u + i * 8u, sizeof(low));
		/* ValidateMode uses strict bounds and a rounded one-percent tolerance. */
		if (frequency > div_u64((u64)low * 99u + 50u, 100u) &&
		    frequency < div_u64((u64)high * 101u + 50u, 100u))
			return true;
	}
	return false;
}

static bool nv_rs_modeset_check_mode_validation(const u8 *mv,
						const struct nv_rs_nvkms_mode_timing *mt)
{
	u32 stereo_mode, dsc_mode, dsc_bpp, overrides;
	u64 hsync_hz;

	if (!mv || !mt || mt->htotal == 0 || mt->vtotal == 0)
		return false;
	if (nv_rs_nvkms_mode_validate(mt, 16384u, 16384u, 2400000u) != 0)
		return false;

	/* NvKmsModeValidationParams offsets (stock 580 nvkms-api.h):
	 * +4 stereoMode(u32), +12 validSyncs { +0 ignoreEdid(u8), +4 horizSyncHz(72 B),
	 * +76 vertRefreshHz1k(72 B) }, +160 dscMode(u32), +164 dscOverrideBitsPerPixelX16(u32). */
	memcpy(&stereo_mode, mv + 4u, 4);
	memcpy(&overrides, mv + 8u, 4);
	memcpy(&dsc_mode, mv + 160u, 4);
	memcpy(&dsc_bpp, mv + 164u, 4);
	if (stereo_mode != 0u || dsc_mode > 2u)
		return false;
	if (dsc_bpp != 0u && (dsc_bpp < 128u || dsc_bpp > 512u))
		return false;

	/* Clock per horizontal period, rounded as in the stock axb_div_c().
	 * RRx1k already represents the field rate for interlace and the frame
	 * rate for doublescan. Both VALIDATE_MODE entry points supply it. */
	hsync_hz = div_u64((u64)mt->pixel_clock_khz * 1000u + mt->htotal / 2u, mt->htotal);
	return ((overrides & (1u << 2)) || nv_rs_frequency_in_ranges(mv + 16u, hsync_hz)) &&
	       ((overrides & (1u << 3)) || nv_rs_frequency_in_ranges(mv + 88u, mt->refresh_mhz));
}

/* Encode nv_rs_nvkms_mode_timing into NvModeTimings (580.178.04,
 * src/common/unix/common/inc/nv_mode_timings.h). _nv000614kms clears 48
 * bytes and stores sizeMM.w and sizeMM.h at 0x1e and 0x20, respectively. */
static void nv_rs_modeset_encode_nv_mode_timings(u8 dst[48],
						 const struct nv_rs_nvkms_mode_timing *mt)
{
	u64 pclk_hz = (u64)mt->pixel_clock_khz * 1000ULL;
	u16 hv = (u16)mt->hdisplay;
	u16 hss = (u16)mt->hsync_start;
	u16 hse = (u16)mt->hsync_end;
	u16 ht = (u16)mt->htotal;
	u16 vv = (u16)mt->vdisplay;
	u16 vss = (u16)mt->vsync_start;
	u16 vse = (u16)mt->vsync_end;
	u16 vt = (u16)mt->vtotal;

	memset(dst, 0, 48);
	memcpy(dst + 0u, &pclk_hz, 8);
	memcpy(dst + 8u, &mt->refresh_mhz, 4);
	memcpy(dst + 12u, &hv, 2);
	memcpy(dst + 14u, &hss, 2);
	memcpy(dst + 16u, &hse, 2);
	memcpy(dst + 18u, &ht, 2);
	memcpy(dst + 22u, &vv, 2);
	memcpy(dst + 24u, &vss, 2);
	memcpy(dst + 26u, &vse, 2);
	memcpy(dst + 28u, &vt, 2);
	memcpy(dst + 30u, mt->image_size_mm, sizeof(mt->image_size_mm));
	dst[34] = (mt->flags & 0x10u) ? 1u : 0u; /* interlaced */
	dst[36] = (mt->flags & 0x01u) ? 1u : 0u; /* hSyncPos */
	dst[37] = (mt->flags & 0x02u) ? 1u : 0u; /* hSyncNeg */
	dst[38] = (mt->flags & 0x04u) ? 1u : 0u; /* vSyncPos */
	dst[39] = (mt->flags & 0x08u) ? 1u : 0u; /* vSyncNeg */
}

static long nv_rs_modeset_validate_mode_index(struct nv_rs_modeset_file *f,
					      const struct nv_rs_kms_ioctl_params *p)
{
	u8 *req_buf = NULL;
	u32 dev_h = 0, disp_h = 0, dpy_id = 0, mode_idx = 0;
	struct nv_rs_kms_device *kms_dev = NULL;
	struct nv_rs_nvkms_mode_timing mt;
	u8 *edid_buf = NULL;
	u8 *reply = NULL;
	u32 edid_len = 0;
	int mrc, rc;

	if (!p->address || p->size != 720u)
		return -EINVAL;
	req_buf = kzalloc(208u, GFP_KERNEL);
	if (!req_buf)
		return -ENOMEM;
	if (copy_from_user(req_buf, (const void __user *)(uintptr_t)p->address, 208u)) {
		kfree(req_buf);
		return -EFAULT;
	}
	memcpy(&dev_h, req_buf + 0u, 4);
	memcpy(&disp_h, req_buf + 4u, 4);
	memcpy(&dpy_id, req_buf + 8u, 4);
	/* Stock 580 NvKmsValidateModeIndexRequest: modeValidation is 176 B at +12,
	 * modeIndex is u32 at +188 (+0xbc). */
	memcpy(&mode_idx, req_buf + 188u, 4);

	rc = nv_rs_nvkms_validate_mode_index(p->address, p->size, dev_h, disp_h, dpy_id);
	if (rc) {
		kfree(req_buf);
		return rc;
	}
	if (!nv_rs_modeset_has_disp(f, dev_h, disp_h)) {
		kfree(req_buf);
		return -EINVAL;
	}
	(void)nv_rs_modeset_get_device_info(f, dev_h, NULL, NULL, NULL, &kms_dev);

	edid_buf = kzalloc(NV_RS_KMS_EDID_MAX_BYTES, GFP_KERNEL);
	if (!edid_buf) {
		kfree(req_buf);
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOMEM;
	}
	reply = kzalloc(0x200u, GFP_KERNEL);
	if (!reply) {
		kfree(edid_buf);
		kfree(req_buf);
		if (kms_dev)
			kms_close_device(kms_dev);
		return -ENOMEM;
	}

	if (kms_dev) {
		(void)kms_get_edid(kms_dev, dpy_id, edid_buf, NV_RS_KMS_EDID_MAX_BYTES, &edid_len);
		kms_close_device(kms_dev);
		kms_dev = NULL;
	}
	memset(&mt, 0, sizeof(mt));
	mrc = nv_rs_nvkms_mode_from_edid(edid_buf, edid_len, mode_idx, &mt);
	kfree(edid_buf);

	/* Exact 580 NvKmsValidateModeIndexReply at +0xd0 (512 bytes):
	 * +0 end(u8), +1 valid(u8), +8 NvKmsMode { timings(48 B), name[32] },
	 * +236 preferredMode(u8), +237 description[64], +304 source(u32: NvKmsModeSource). */
	if (mrc == 0) {
		u32 source = mt.source;

		reply[0] = 0u; /* end = FALSE */
		reply[236] = mt.preferred ? 1u : 0u;
		memcpy(reply + 304u, &source, sizeof(source));
		if (nv_rs_modeset_check_mode_validation(req_buf + 12u, &mt)) {
			reply[1] = 1u; /* valid = TRUE */
			nv_rs_modeset_encode_nv_mode_timings(reply + 8u, &mt);
			scnprintf((char *)(reply + 8u + 48u), 32, "%ux%u",
				  mt.hdisplay, mt.vdisplay);
			scnprintf((char *)(reply + 237u), 64, "%ux%u@%u.%03uHz",
				  mt.hdisplay, mt.vdisplay,
				  mt.refresh_mhz / 1000u, mt.refresh_mhz % 1000u);
		} else {
			reply[1] = 0u; /* candidate exists, but failed validation constraints */
		}
	} else {
		reply[0] = 1u; /* end = TRUE */
		reply[1] = 0u; /* valid = FALSE */
	}

	kfree(req_buf);
	rc = copy_to_user((u8 __user *)(uintptr_t)p->address + 0xd0u, reply, 0x200u) ? -EFAULT : 0;
	kfree(reply);
	return rc;
}

static long nv_rs_modeset_validate_mode(struct nv_rs_modeset_file *f,
					const struct nv_rs_kms_ioctl_params *p)
{
	u8 *req_buf = NULL;
	u32 dev_h = 0, disp_h = 0, dpy_id = 0;
	struct nv_rs_nvkms_mode_timing mt;
	u64 pclk_hz = 0;
	u16 hv = 0, hss = 0, hse = 0, ht = 0, vv = 0, vss = 0, vse = 0, vt = 0;
	u8 *reply;
	bool valid;
	int rc;

	if (!p->address || p->size != 640u)
		return -EINVAL;
	req_buf = kzalloc(288u, GFP_KERNEL);
	if (!req_buf)
		return -ENOMEM;
	if (copy_from_user(req_buf, (const void __user *)(uintptr_t)p->address, 288u)) {
		kfree(req_buf);
		return -EFAULT;
	}
	memcpy(&dev_h, req_buf + 0u, 4);
	memcpy(&disp_h, req_buf + 4u, 4);
	memcpy(&dpy_id, req_buf + 8u, 4);
	rc = nv_rs_nvkms_validate_mode(p->address, p->size, dev_h, disp_h, dpy_id);
	if (rc) {
		kfree(req_buf);
		return rc;
	}
	if (!nv_rs_modeset_has_disp(f, dev_h, disp_h)) {
		kfree(req_buf);
		return -EINVAL;
	}

	/* Stock 580 NvKmsValidateModeRequest: modeValidation at +12 (176 B),
	 * mode (NvKmsMode: 48 B NvModeTimings + 32 B name) at +192 (+0xc0). */
	memset(&mt, 0, sizeof(mt));
	memcpy(&pclk_hz, req_buf + 0xc0u + 0u, 8);
	memcpy(&mt.refresh_mhz, req_buf + 0xc0u + 8u, 4);
	memcpy(&hv, req_buf + 0xc0u + 12u, 2);
	memcpy(&hss, req_buf + 0xc0u + 14u, 2);
	memcpy(&hse, req_buf + 0xc0u + 16u, 2);
	memcpy(&ht, req_buf + 0xc0u + 18u, 2);
	memcpy(&vv, req_buf + 0xc0u + 22u, 2);
	memcpy(&vss, req_buf + 0xc0u + 24u, 2);
	memcpy(&vse, req_buf + 0xc0u + 26u, 2);
	memcpy(&vt, req_buf + 0xc0u + 28u, 2);
	{
		u64 pclk_khz = div_u64(pclk_hz, 1000u);

		mt.pixel_clock_khz = (pclk_khz > 2400000ULL) ? 0u : (u32)pclk_khz;
	}
	mt.hdisplay = hv;
	mt.hsync_start = hss;
	mt.hsync_end = hse;
	mt.htotal = ht;
	mt.vdisplay = vv;
	mt.vsync_start = vss;
	mt.vsync_end = vse;
	mt.vtotal = vt;
	if (req_buf[0xc0u + 34u])
		mt.flags |= 0x10u;
	if (req_buf[0xc0u + 36u])
		mt.flags |= 0x01u;
	if (req_buf[0xc0u + 37u])
		mt.flags |= 0x02u;
	if (req_buf[0xc0u + 38u])
		mt.flags |= 0x04u;
	if (req_buf[0xc0u + 39u])
		mt.flags |= 0x08u;

	valid = (mt.pixel_clock_khz != 0u) &&
		nv_rs_modeset_check_mode_validation(req_buf + 12u, &mt);
	kfree(req_buf);

	reply = kzalloc(0x160u, GFP_KERNEL);
	if (!reply)
		return -ENOMEM;
	reply[0] = valid ? 1u : 0u; /* +0x120 valid */
	rc = copy_to_user((u8 __user *)(uintptr_t)p->address + 0x120u, reply, 0x160u) ? -EFAULT : 0;
	kfree(reply);
	return rc;
}

static long nv_rs_modeset_set_mode(struct nv_rs_modeset_file *f,
				   const struct nv_rs_kms_ioctl_params *p)
{
	/* Exact 580.178.04 NvKmsSetModeRequest: +0x00 deviceHandle, +0x04 commit (u8 + pad),
	 * +0x08 requestedDispsBitMask (nvkms-api.h:2039-2062). */
	u32 req[3] = { 0, 0, 0 };
	struct nv_rs_kms_device_slot *dev;
	u8 commit_flag;
	u32 disps_mask;
	bool authorized = false;
	int rc;

	if (!p->address || p->size != 171936u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	commit_flag = (u8)(req[1] & 0xffu);
	disps_mask = req[2];
	rc = nv_rs_nvkms_validate_set_mode(p->address, p->size, req[0], disps_mask);
	if (rc)
		return rc;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req[0]);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (nv_rs_modeset_is_owner_locked(f, dev) ||
	    nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 2u /* MODESET */) ||
	    nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 3u /* SUB_OWNER */))
		authorized = true;
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);

	if (!authorized)
		return -EPERM;

	{
		struct nv_rs_kms_device *kms_dev = NULL;
		u32 num_disps = 0;

		if (!nv_rs_modeset_get_device_info(f, req[0], NULL, &num_disps, NULL, &kms_dev) ||
		    !kms_dev)
			return -ENODEV;
		if (num_disps == 0 || (disps_mask & ~((1u << num_disps) - 1u)) != 0) {
			kms_close_device(kms_dev);
			return -EINVAL;
		}
		mutex_lock(&nv_rs_kms_lock);
		if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready ||
		    !kms_dev->core_pb.cpu_va) {
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ENODEV;
		}
		if (commit_flag != 0) {
			/* Full per-head NVKMS chardev modeset commit is served via DRM atomic/KAPI;
			 * never report fake success without applying requested head configurations. */
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ENODEV;
		}
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
	}
	return 0;
}

static long nv_rs_modeset_flip(struct nv_rs_modeset_file *f,
			       const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 pad;
		u64 p_flip_head;
		u32 num_flip_heads;
		u8  commit;
		u8  pad2[3];
	} req;
	struct nv_rs_kms_device_slot *dev;
	bool authorized = false;
	int rc;

	if (!p->address || p->size != 3112u)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_flip_580(p->address, p->size, req.device_handle,
					   req.p_flip_head, req.num_flip_heads);
	if (rc)
		return rc;

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	dev = nv_rs_modeset_find_device_locked(f, req.device_handle);
	if (!dev) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (nv_rs_modeset_is_owner_locked(f, dev) ||
	    nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 1u /* FLIPPING */) ||
	    nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 2u /* MODESET */) ||
	    nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev->rm_device_id, 3u /* SUB_OWNER */))
		authorized = true;
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);

	if (!authorized)
		return -EPERM;

	{
		struct nv_rs_kms_device *kms_dev = NULL;
		u32 num_heads = 0;
		u32 fh_hdr[2] = { 0, 0 }; /* NvKmsFlipRequestOneHead: sd, head */

		if (!nv_rs_modeset_get_device_info(f, req.device_handle, NULL, NULL, &num_heads,
						   &kms_dev) ||
		    !kms_dev)
			return -ENODEV;
		if (copy_from_user(fh_hdr, (const void __user *)(uintptr_t)req.p_flip_head,
				   sizeof(fh_hdr))) {
			kms_close_device(kms_dev);
			return -EFAULT;
		}
		if (fh_hdr[0] != 0 || fh_hdr[1] >= num_heads) {
			kms_close_device(kms_dev);
			return -EINVAL;
		}
		mutex_lock(&nv_rs_kms_lock);
		if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready ||
		    !kms_dev->core_pb.cpu_va) {
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ENODEV;
		}
		if (req.commit != 0) {
			/* Full per-head surface flip commit is served via DRM atomic/KAPI;
			 * do not report fake success without programming the requested surface. */
			mutex_unlock(&nv_rs_kms_lock);
			kms_close_device(kms_dev);
			return -ENODEV;
		}
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
	}
	return 0;
}

static long nv_rs_modeset_set_dpy_attribute(struct nv_rs_modeset_file *f,
					    const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 disp_handle;
		u32 dpy_id;
		u32 attr;
		s64 value;
	} req;
	u32 rm_dev_id = 0;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_dpy_attribute(p->address, p->size, req.device_handle,
						    req.disp_handle, req.dpy_id);
	if (rc)
		return rc;
	if (!nv_rs_modeset_find_conn_type(f, req.device_handle, req.disp_handle,
					  req.dpy_id, &rm_dev_id, NULL))
		return -EINVAL;
	{
		struct nv_rs_nvkms_attr_valid_values vv;

		memset(&vv, 0, sizeof(vv));
		rc = nv_rs_nvkms_dpy_attr_valid(req.attr, &vv);
		if (rc)
			return rc;
		if (!(vv.flags & 2u))
			return -EPERM;
		if (req.value < vv.min_or_mask || req.value > vv.max_val)
			return -EINVAL;
	}
	if (req.attr == 29u) {
		/* NV_KMS_DPY_ATTRIBUTE_DPMS (29): hold owner_lock across authorization,
		 * hardware power control, and readable-state update (lock order:
		 * nv_rs_modeset_owner_lock -> f->lock -> nv_rs_kms_lock). */
		struct nv_rs_kms_device *kms_dev = NULL;
		struct nv_rs_kms_device_slot *dev_slot;
		bool authorized = false;

		mutex_lock(&nv_rs_modeset_owner_lock);
		mutex_lock(&f->lock);
		dev_slot = nv_rs_modeset_find_device_locked(f, req.device_handle);
		if (dev_slot &&
		    (nv_rs_modeset_is_owner_locked(f, dev_slot) ||
		     nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev_slot->rm_device_id, 2u) ||
		     nv_rs_nvkms_perm_has((u64)(uintptr_t)f, dev_slot->rm_device_id, 3u))) {
			authorized = true;
			kms_dev = dev_slot->kms_dev;
		}
		if (!authorized) {
			mutex_unlock(&f->lock);
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return -EPERM;
		}
		if (!kms_dev) {
			mutex_unlock(&f->lock);
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return -ENODEV;
		}
		mutex_lock(&nv_rs_kms_lock);
		rc = kms_set_monitor_power_gsp(kms_dev, req.dpy_id, req.value == 0);
		mutex_unlock(&nv_rs_kms_lock);
		mutex_unlock(&f->lock);
		if (rc) {
			mutex_unlock(&nv_rs_modeset_owner_lock);
			return rc;
		}
		(void)nv_rs_nvkms_dpy_attr_set(rm_dev_id, req.dpy_id, 29u, req.value);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		if (copy_to_user((u8 __user *)(uintptr_t)p->address + 24u, &zero, sizeof(zero)))
			return -EFAULT;
		return 0;
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_dpy_attr_set(rm_dev_id, req.dpy_id, req.attr, req.value);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc == -EOPNOTSUPP ? -ENODEV : rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 24u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_get_dpy_attribute(struct nv_rs_modeset_file *f,
					    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* dev, disp, dpyId, attr */
	u32 rm_dev_id = 0, conn_type = NV_RS_KMS_CONN_DP;
	s64 val = 0;
	int rc;

	if (!p->address || p->size != 24u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_dpy_attribute(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_find_conn_type(f, req[0], req[1], req[2], &rm_dev_id, &conn_type))
		return -EINVAL;

	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_dpy_attr_get(rm_dev_id, req[2], req[3], &val);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	/* Resolve DigitalSignal (stock enum ID 19) from the actual queried connector type.
	 * Stock enum NvKmsDpyAttributeDigitalSignalValue: LVDS=0, TMDS=1, DISPLAYPORT=2. */
	if (req[3] == 19u) {
		switch (conn_type) {
		case NV_RS_KMS_CONN_HDMI:
		case NV_RS_KMS_CONN_DVI:
			val = 1; /* NV_KMS_DPY_ATTRIBUTE_DIGITAL_SIGNAL_TMDS */
			break;
		case NV_RS_KMS_CONN_VGA:
			val = 0;
			break;
		default:
			val = 2; /* NV_KMS_DPY_ATTRIBUTE_DIGITAL_SIGNAL_DISPLAYPORT */
			break;
		}
	}
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &val, sizeof(val)))
		return -EFAULT;
	return 0;
}

/* Encode internal Rust NvkmsAttrValidValues into stock 580 24-byte
 * NvKmsAttributeValidValuesCommonReply: readable(+0), writable(+1), type(+4),
 * range{min(+8), max(+16)} or bits.ints(+8). */
static void nv_rs_modeset_encode_attr_valid_values(
	const struct nv_rs_nvkms_attr_valid_values *vv, u8 out[24])
{
	u32 api_type;

	memset(out, 0, 24);
	out[0] = (vv->flags & 1u) ? 1u : 0u; /* readable */
	out[1] = (vv->flags & 2u) ? 1u : 0u; /* writable */
	switch (vv->value_type) {
	case 1u:
		api_type = 2u; /* NV_KMS_ATTRIBUTE_TYPE_INTBITS */
		break;
	case 2u:
		api_type = 1u; /* NV_KMS_ATTRIBUTE_TYPE_BOOLEAN */
		break;
	case 0u:
	default:
		api_type = 3u; /* NV_KMS_ATTRIBUTE_TYPE_RANGE */
		break;
	}
	memcpy(out + 4u, &api_type, sizeof(api_type));
	if (api_type == 3u) {
		memcpy(out + 8u, &vv->min_or_mask, sizeof(vv->min_or_mask));
		memcpy(out + 16u, &vv->max_val, sizeof(vv->max_val));
	} else if (api_type == 2u) {
		u32 bits = (u32)vv->min_or_mask;

		memcpy(out + 8u, &bits, sizeof(bits));
	}
}

static long nv_rs_modeset_get_dpy_attribute_valid_values(struct nv_rs_modeset_file *f,
							 const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* dev, disp, dpyId, attr */
	struct nv_rs_nvkms_attr_valid_values vv;
	u8 reply[24];
	int rc;

	if (!p->address || p->size != 40u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_dpy_attribute_valid_values(p->address, p->size,
								 req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_find_conn_type(f, req[0], req[1], req[2], NULL, NULL))
		return -EINVAL;
	memset(&vv, 0, sizeof(vv));
	rc = nv_rs_nvkms_dpy_attr_valid(req[3], &vv);
	if (rc)
		return rc;
	nv_rs_modeset_encode_attr_valid_values(&vv, reply);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_set_disp_attribute(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	struct {
		u32 device_handle;
		u32 disp_handle;
		u32 attr;
		u32 pad;
		s64 value;
	} req;
	u32 rm_dev_id = 0;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(&req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_disp_attribute(p->address, p->size, req.device_handle,
						     req.disp_handle);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req.device_handle, req.disp_handle))
		return -EINVAL;
	if (!nv_rs_modeset_get_device_info(f, req.device_handle, &rm_dev_id, NULL, NULL, NULL))
		return -EINVAL;
	{
		struct nv_rs_nvkms_attr_valid_values vv;

		memset(&vv, 0, sizeof(vv));
		rc = nv_rs_nvkms_disp_attr_valid(req.attr, &vv);
		if (rc)
			return rc;
		if (!(vv.flags & 2u))
			return -EPERM;
		if (req.value < vv.min_or_mask || req.value > vv.max_val)
			return -EINVAL;
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_disp_attr_set(rm_dev_id, req.disp_handle, req.attr, req.value);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc == -EOPNOTSUPP ? -ENODEV : rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 24u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_get_disp_attribute(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* dev, disp, attr */
	u32 rm_dev_id = 0;
	s64 val = 0;
	int rc;

	if (!p->address || p->size != 24u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_disp_attribute(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	if (!nv_rs_modeset_get_device_info(f, req[0], &rm_dev_id, NULL, NULL, NULL))
		return -EINVAL;

	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_disp_attr_get(rm_dev_id, req[1], req[2], &val);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &val, sizeof(val)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_get_disp_attribute_valid_values(struct nv_rs_modeset_file *f,
							  const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* dev, disp, attr */
	struct nv_rs_nvkms_attr_valid_values vv;
	u8 reply[24];
	int rc;

	if (!p->address || p->size != 40u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_disp_attribute_valid_values(p->address, p->size,
								  req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	memset(&vv, 0, sizeof(vv));
	rc = nv_rs_nvkms_disp_attr_valid(req[2], &vv);
	if (rc)
		return rc;
	nv_rs_modeset_encode_attr_valid_values(&vv, reply);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, reply, sizeof(reply)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_set_framelock_attribute(const struct nv_rs_kms_ioctl_params *p)
{
	u32 fl_handle = 0;
	int rc;

	if (!p->address || p->size != 24u)
		return -EINVAL;
	if (copy_from_user(&fl_handle, (const void __user *)(uintptr_t)p->address, sizeof(fl_handle)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_framelock_attribute(p->address, p->size, fl_handle);
	if (rc)
		return rc;
	/* No Quadro Sync / framelock boards attached (numFrameLocks == 0). */
	return -EINVAL;
}

static long nv_rs_modeset_get_framelock_attribute(const struct nv_rs_kms_ioctl_params *p)
{
	u32 fl_handle = 0;
	int rc;

	if (!p->address || p->size != 16u)
		return -EINVAL;
	if (copy_from_user(&fl_handle, (const void __user *)(uintptr_t)p->address, sizeof(fl_handle)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_framelock_attribute(p->address, p->size, fl_handle);
	if (rc)
		return rc;
	/* No Quadro Sync / framelock boards attached (numFrameLocks == 0). */
	return -EINVAL;
}

static long nv_rs_modeset_get_framelock_attribute_valid_values(
	const struct nv_rs_kms_ioctl_params *p)
{
	u32 fl_handle = 0;
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(&fl_handle, (const void __user *)(uintptr_t)p->address, sizeof(fl_handle)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_framelock_attr_valid_values(p->address, p->size, fl_handle);
	if (rc)
		return rc;
	/* No Quadro Sync / framelock boards attached (numFrameLocks == 0). */
	return -EINVAL;
}

static long nv_rs_modeset_get_3dvision_dongle_param_bytes(struct nv_rs_modeset_file *f,
							  const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* dev, disp, dpyId */
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_3dvision_dongle_param_bytes(p->address, p->size,
								  req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_set_3dvision_aegis_params(struct nv_rs_modeset_file *f,
						    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	int rc;

	if (!p->address || p->size != 24u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_3dvision_aegis_params(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_set_layer_position(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	/* Exact 580.178.04 NvKmsSetLayerPositionRequest (1192 B + 4 B reply = 1196 B):
	 * +0x00 u32 deviceHandle
	 * +0x04 u32 requestedDispsBitMask
	 * +0x08 disp[8] (each 148 B: +0x00 requestedHeadsBitMask,
	 *        +0x04 head[4] (each 36 B: s16 layerPosition[8][2] + u32 requestedLayerBitMask)). */
	u8 *buf;
	u32 dev_handle = 0, disps_mask = 0;
	u32 num_disps = 0, num_heads = 0;
	struct nv_rs_kms_device *kms_dev = NULL;
	u32 d, h;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 1196u)
		return -EINVAL;
	buf = kzalloc(1192u, GFP_KERNEL);
	if (!buf)
		return -ENOMEM;
	if (copy_from_user(buf, (const void __user *)(uintptr_t)p->address, 1192u)) {
		kfree(buf);
		return -EFAULT;
	}
	memcpy(&dev_handle, buf + 0u, 4u);
	memcpy(&disps_mask, buf + 4u, 4u);
	rc = nv_rs_nvkms_validate_set_layer_position(p->address, p->size, dev_handle,
						     disps_mask, 0u);
	if (rc) {
		kfree(buf);
		return rc;
	}
	if (!nv_rs_modeset_get_device_info(f, dev_handle, NULL, &num_disps, &num_heads,
					   &kms_dev) ||
	    !kms_dev) {
		kfree(buf);
		return -EINVAL;
	}
	/* Validate all selected disps, heads, and layers before any hardware write. */
	if (disps_mask == 0 || (disps_mask & ~((1u << num_disps) - 1u)) != 0 ||
	    num_disps > 8u || num_heads > NV_RS_KMS_MAX_HEADS) {
		kms_close_device(kms_dev);
		kfree(buf);
		return -EINVAL;
	}
	for (d = 0; d < num_disps; d++) {
		u32 hmask = 0;
		const u8 *disp_p;

		if (!(disps_mask & BIT(d)))
			continue;
		disp_p = buf + 8u + d * 148u;
		memcpy(&hmask, disp_p, 4u);
		if ((hmask & ~((1u << num_heads) - 1u)) != 0) {
			kms_close_device(kms_dev);
			kfree(buf);
			return -EINVAL;
		}
		for (h = 0; h < num_heads; h++) {
			u32 lmask = 0;

			if (!(hmask & BIT(h)))
				continue;
			memcpy(&lmask, disp_p + 4u + h * 36u + 32u, 4u);
			/* Only primary layer 0 has an allocated Window channel per head. */
			if ((lmask & ~1u) != 0) {
				kms_close_device(kms_dev);
				kfree(buf);
				return -EINVAL;
			}
		}
	}
	mutex_lock(&nv_rs_kms_lock);
	if (!kms_dev->disp_bar0 || !kms_dev->hw_channels_ready) {
		mutex_unlock(&nv_rs_kms_lock);
		kms_close_device(kms_dev);
		kfree(buf);
		return -ENODEV;
	}
	/* Verify every targeted head has an allocated Window channel before any write. */
	for (d = 0; d < num_disps; d++) {
		u32 hmask = 0;
		const u8 *disp_p;

		if (!(disps_mask & BIT(d)))
			continue;
		disp_p = buf + 8u + d * 148u;
		memcpy(&hmask, disp_p, 4u);
		for (h = 0; h < num_heads; h++) {
			u32 lmask = 0;

			if (!(hmask & BIT(h)))
				continue;
			memcpy(&lmask, disp_p + 4u + h * 36u + 32u, 4u);
			if ((lmask & 1u) && !kms_dev->win_ready[h]) {
				mutex_unlock(&nv_rs_kms_lock);
				kms_close_device(kms_dev);
				kfree(buf);
				return -ENODEV;
			}
		}
	}
	for (d = 0; d < num_disps; d++) {
		u32 hmask = 0;
		const u8 *disp_p;

		if (!(disps_mask & BIT(d)))
			continue;
		disp_p = buf + 8u + d * 148u;
		memcpy(&hmask, disp_p, 4u);
		for (h = 0; h < num_heads; h++) {
			u32 lmask = 0;
			const u8 *head_p;

			if (!(hmask & BIT(h)))
				continue;
			head_p = disp_p + 4u + h * 36u;
			memcpy(&lmask, head_p + 32u, 4u);
			if (lmask & 1u) {
				s16 lx = 0, ly = 0;
				void __iomem *win_imm;
				u32 pos;

				memcpy(&lx, head_p, 2u);
				memcpy(&ly, head_p + 2u, 2u);
				win_imm = kms_dev->disp_bar0 + 0x38000U +
					  h * NV_UDISP_CHANNEL_STRIDE;
				pos = (((u32)(s32)ly & 0xffffU) << 16) |
				      ((u32)(s32)lx & 0xffffU);
				writel(pos, win_imm + 0x208U);
				writel(0U, win_imm + 0x200U);
				kms_dev->heads[h].layer_x = lx;
				kms_dev->heads[h].layer_y = ly;
			}
		}
	}
	mutex_unlock(&nv_rs_kms_lock);
	kms_close_device(kms_dev);
	kfree(buf);
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 1192u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_register_deferred_request_fifo(struct nv_rs_modeset_file *f,
							 const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* deviceHandle, surfaceHandle */
	u32 fifo_handle = 0;
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_register_deferred_request_fifo(p->address, p->size,
								 req[0], req[1]);
	if (rc)
		return rc;
	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req[0])) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	if (!nv_rs_nvkms_surface_exists((u64)(uintptr_t)f, req[0], req[1])) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_fifo_register((u64)(uintptr_t)f, req[0], req[1], &fifo_handle);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, &fifo_handle,
			 sizeof(fifo_handle))) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		(void)nv_rs_nvkms_fifo_unregister((u64)(uintptr_t)f, req[0], fifo_handle);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EFAULT;
	}
	return 0;
}

static long nv_rs_modeset_unregister_deferred_request_fifo(struct nv_rs_modeset_file *f,
							   const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* deviceHandle, fifoHandle */
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_unregister_deferred_request_fifo(p->address, p->size,
								   req[0], req[1]);
	if (rc)
		return rc;
	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req[0])) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_fifo_unregister((u64)(uintptr_t)f, req[0], req[1]);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_grant_swap_group(struct nv_rs_modeset_file *f,
					   const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* deviceHandle, swapGroupHandle, fd */
	u32 zero = 0;
	struct file *filp;
	struct nv_rs_modeset_file *grant_f;
	int rc;

	if (!p->address || p->size != 16u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_grant_swap_group(p->address, p->size,
						   req[0], req[1], (s32)req[2]);
	if (rc)
		return rc;
	filp = fget((s32)req[2]);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	grant_f = filp->private_data;
	if (atomic_cmpxchg(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH, NV_RS_FD_ROLE_RESERVING) !=
	    NV_RS_FD_ROLE_FRESH) {
		fput(filp);
		return -EINVAL;
	}

	/* Write the 4-byte zero reply BEFORE publishing the swap-group grant so a reply
	 * fault leaves zero grant published and restores grant_f to NV_RS_FD_ROLE_FRESH. */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &zero, sizeof(zero))) {
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
		fput(filp);
		return -EFAULT;
	}

	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req[0])) {
		rc = -EINVAL;
	} else {
		rc = nv_rs_nvkms_sg_grant((u64)(uintptr_t)f, req[0], req[1],
					  (u64)(uintptr_t)grant_f);
	}
	if (rc == 0)
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_GRANT_SG);
	else
		atomic_set(&grant_f->fd_role, NV_RS_FD_ROLE_FRESH);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	fput(filp);
	return rc;
}

static long nv_rs_modeset_acquire_swap_group(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	s32 grant_fd = -1;
	struct file *filp;
	struct nv_rs_modeset_file *grant_f;
	u32 rm_device_id = 0;
	u64 pending_token = 0;
	u32 reply[2] = { 0, 0 }; /* deviceHandle, swapGroupHandle */
	u32 i;
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(&grant_fd, (const void __user *)(uintptr_t)p->address,
			   sizeof(grant_fd)))
		return -EFAULT;
	if (grant_fd < 0)
		return -EBADF;
	filp = fget(grant_fd);
	if (!filp)
		return -EBADF;
	if (filp->f_op != &nv_rs_modeset_fops || !filp->private_data) {
		fput(filp);
		return -EINVAL;
	}
	grant_f = filp->private_data;
	if (atomic_read(&grant_f->fd_role) != NV_RS_FD_ROLE_GRANT_SG) {
		fput(filp);
		return -EINVAL;
	}

	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_sg_grant_rm_dev((u64)(uintptr_t)grant_f, &rm_device_id);
	if (rc) {
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return rc;
	}
	mutex_lock(&f->lock);
	for (i = 0; i < NV_RS_KMS_MAX_DEVICES_PER_FILE; i++) {
		if (f->devices[i].in_use && f->devices[i].rm_device_id == rm_device_id) {
			reply[0] = f->devices[i].handle;
			break;
		}
	}
	if (reply[0] == 0) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_validate_acquire_swap_group(p->address, p->size, reply[0], grant_fd);
	if (rc == 0) {
		rc = nv_rs_nvkms_sg_acquire((u64)(uintptr_t)f, reply[0], rm_device_id,
					    (u64)(uintptr_t)grant_f, &reply[1], &pending_token);
	}
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc) {
		fput(filp);
		return rc;
	}

	/* Keep filp reference alive until commit/rollback finishes so grant_f's address
	 * cannot be freed and reused before the terminal state transition completes. */
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 4u, reply, sizeof(reply))) {
		mutex_lock(&nv_rs_modeset_owner_lock);
		nv_rs_nvkms_sg_rollback((u64)(uintptr_t)grant_f, (u64)(uintptr_t)f,
					reply[0], reply[1], pending_token);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		fput(filp);
		return -EFAULT;
	}
	mutex_lock(&nv_rs_modeset_owner_lock);
	nv_rs_nvkms_sg_commit((u64)(uintptr_t)grant_f, pending_token);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	fput(filp);
	return 0;
}

static long nv_rs_modeset_release_swap_group(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* deviceHandle, swapGroupHandle */
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_release_swap_group(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	mutex_lock(&nv_rs_modeset_owner_lock);
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, req[0])) {
		mutex_unlock(&f->lock);
		mutex_unlock(&nv_rs_modeset_owner_lock);
		return -EINVAL;
	}
	rc = nv_rs_nvkms_sg_release((u64)(uintptr_t)f, req[0], req[1]);
	mutex_unlock(&f->lock);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_switch_mux(struct nv_rs_modeset_file *f,
				     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* dev, disp, dpyId, targetState */
	int rc;

	if (!p->address || p->size != 24u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_switch_mux(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	/* No ACPI Optimus display MUX present on discrete PCIe GPUs. */
	return -ENODEV;
}

static long nv_rs_modeset_get_mux_state(struct nv_rs_modeset_file *f,
					const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 }; /* dev, disp, dpyId */
	u32 state = 2; /* NV_KMS_MUX_STATE_DISCRETE */
	int rc;

	if (!p->address || p->size != 16u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_get_mux_state(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &state, sizeof(state)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_set_fliplock_group(struct nv_rs_modeset_file *f,
					     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 }; /* dev, disp, head, groupId */
	u32 rm_dev_id = 0;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 20u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_set_fliplock_group(p->address, p->size, req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp_head(f, req[0], req[1], req[2]))
		return -EINVAL;
	if (!nv_rs_modeset_get_device_info(f, req[0], &rm_dev_id, NULL, NULL, NULL))
		return -EINVAL;
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_fliplock_set(rm_dev_id, req[2], req[3]);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 16u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_enable_vblank_sem_control(struct nv_rs_modeset_file *f,
						    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	int rc;

	if (!p->address || p->size != 328u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_enable_vblank_sem_control(p->address, p->size,
							    req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_disable_vblank_sem_control(struct nv_rs_modeset_file *f,
						     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[4] = { 0, 0, 0, 0 };
	int rc;

	if (!p->address || p->size != 32u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_disable_vblank_sem_control(p->address, p->size,
							     req[0], req[1], req[2]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_accel_vblank_sem_controls(struct nv_rs_modeset_file *f,
						    const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	int rc;

	if (!p->address || p->size != 16u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_accel_vblank_sem_controls(p->address, p->size, req[0], req[1]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_has_disp(f, req[0], req[1]))
		return -EINVAL;
	return -ENODEV;
}

static long nv_rs_modeset_580_cmd_63(struct nv_rs_modeset_file *f,
				     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[3] = { 0, 0, 0 };
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 16u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_580_cmd_63(p->address, p->size, req[0]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_get_device_info(f, req[0], NULL, NULL, NULL, NULL))
		return -EINVAL;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 12u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_580_cmd_64(struct nv_rs_modeset_file *f,
				     const struct nv_rs_kms_ioctl_params *p)
{
	u32 req[2] = { 0, 0 }; /* dev, index (0..=255) */
	u32 rm_dev_id = 0;
	u32 zero = 0;
	int rc;

	if (!p->address || p->size != 12u)
		return -EINVAL;
	if (copy_from_user(req, (const void __user *)(uintptr_t)p->address, sizeof(req)))
		return -EFAULT;
	rc = nv_rs_nvkms_validate_580_cmd_64(p->address, p->size, req[0]);
	if (rc)
		return rc;
	if (!nv_rs_modeset_get_device_info(f, req[0], &rm_dev_id, NULL, NULL, NULL))
		return -EINVAL;
	mutex_lock(&nv_rs_modeset_owner_lock);
	rc = nv_rs_nvkms_cmd64_mark(rm_dev_id, req[1]);
	mutex_unlock(&nv_rs_modeset_owner_lock);
	if (rc)
		return rc;
	if (copy_to_user((u8 __user *)(uintptr_t)p->address + 8u, &zero, sizeof(zero)))
		return -EFAULT;
	return 0;
}

static long nv_rs_modeset_headless_disp_cmd(struct nv_rs_modeset_file *f,
					    const struct nv_rs_kms_ioctl_params *p)
{
	u32 expected;
	u32 device_handle = 0;

	expected = nv_rs_nvkms_param_size_580(p->cmd);
	if (expected == 0 || !p->address || p->size != expected)
		return -EINVAL;
	if (copy_from_user(&device_handle, (const void __user *)(uintptr_t)p->address,
			   sizeof(device_handle)))
		return -EFAULT;
	mutex_lock(&f->lock);
	if (!nv_rs_modeset_find_device_locked(f, device_handle)) {
		mutex_unlock(&f->lock);
		return -EINVAL;
	}
	mutex_unlock(&f->lock);
	return -EINVAL;
}

static long nv_rs_modeset_ioctl(struct file *file, unsigned int cmd,
				unsigned long arg)
{
	struct nv_rs_modeset_file *f = file->private_data;
	struct nv_rs_kms_ioctl_params p;
	int role;

	if (!f)
		return -EINVAL;
	role = atomic_cmpxchg(&f->fd_role, NV_RS_FD_ROLE_FRESH, NV_RS_FD_ROLE_CLIENT);
	if (role == NV_RS_FD_ROLE_RESERVING || role == NV_RS_FD_ROLE_GRANT ||
	    role == NV_RS_FD_ROLE_GRANT_PERM || role == NV_RS_FD_ROLE_GRANT_SG)
		return -EINVAL;
	if (cmd != NV_RS_KMS_IOCTL_IOWR)
		return -ENOTTY;
	if (copy_from_user(&p, (void __user *)arg, sizeof(p)))
		return -EFAULT;

	pr_debug("nvidia_rs_modeset: nvkms ioctl cmd=%u size=%u\n", p.cmd, p.size);
	switch (p.cmd) {
	case NV_RS_KMS_CMD_ALLOC_DEVICE:
		return nv_rs_modeset_alloc_device(f, &p);
	case NV_RS_KMS_CMD_FREE_DEVICE:
		return nv_rs_modeset_free_device(f, &p);
	case NV_RS_KMS_CMD_QUERY_DISP:
		return nv_rs_modeset_query_disp(f, &p);
	case NV_RS_KMS_CMD_QUERY_CONNECTOR_STATIC_DATA:
		return nv_rs_modeset_query_connector_static_data(f, &p);
	case NV_RS_KMS_CMD_QUERY_CONNECTOR_DYNAMIC_DATA:
		return nv_rs_modeset_query_connector_dynamic_data(f, &p);
	case NV_RS_KMS_CMD_QUERY_DPY_STATIC_DATA:
		return nv_rs_modeset_query_dpy_static_data(f, &p);
	case NV_RS_KMS_CMD_QUERY_DPY_DYNAMIC_DATA:
		return nv_rs_modeset_query_dpy_dynamic_data(f, &p);
	case NV_RS_KMS_CMD_VALIDATE_MODE_INDEX:
		return nv_rs_modeset_validate_mode_index(f, &p);
	case NV_RS_KMS_CMD_VALIDATE_MODE:
		return nv_rs_modeset_validate_mode(f, &p);
	case NV_RS_KMS_CMD_SET_MODE:
		return nv_rs_modeset_set_mode(f, &p);
	case NV_RS_KMS_CMD_SET_CURSOR_IMAGE:
		return nv_rs_modeset_set_cursor_image(f, &p);
	case NV_RS_KMS_CMD_MOVE_CURSOR:
		return nv_rs_modeset_move_cursor(f, &p);
	case NV_RS_KMS_CMD_SET_LUT:
		return nv_rs_modeset_set_lut(f, &p);
	case NV_RS_KMS_CMD_CHECK_LUT_NOTIFIER:
		return nv_rs_modeset_check_lut_notifier(f, &p);
	case NV_RS_KMS_CMD_IDLE_BASE_CHANNEL:
		return nv_rs_modeset_idle_base_channel(f, &p);
	case NV_RS_KMS_CMD_FLIP:
		return nv_rs_modeset_flip(f, &p);
	case NV_RS_KMS_CMD_DECLARE_DYNAMIC_DPY_INTEREST:
		return nv_rs_modeset_declare_dynamic_dpy_interest(f, &p);
	case NV_RS_KMS_CMD_REGISTER_SURFACE:
		return nv_rs_modeset_register_surface(f, &p);
	case NV_RS_KMS_CMD_UNREGISTER_SURFACE:
		return nv_rs_modeset_unregister_surface(f, &p);
	case NV_RS_KMS_CMD_GRANT_SURFACE:
		return nv_rs_modeset_grant_surface(f, &p);
	case NV_RS_KMS_CMD_ACQUIRE_SURFACE:
		return nv_rs_modeset_acquire_surface(f, &p);
	case NV_RS_KMS_CMD_RELEASE_SURFACE:
		return nv_rs_modeset_release_surface(f, &p);
	case NV_RS_KMS_CMD_SET_DPY_ATTRIBUTE:
		return nv_rs_modeset_set_dpy_attribute(f, &p);
	case NV_RS_KMS_CMD_GET_DPY_ATTRIBUTE:
		return nv_rs_modeset_get_dpy_attribute(f, &p);
	case NV_RS_KMS_CMD_GET_DPY_ATTRIBUTE_VALID_VALUES:
		return nv_rs_modeset_get_dpy_attribute_valid_values(f, &p);
	case NV_RS_KMS_CMD_SET_DISP_ATTRIBUTE:
		return nv_rs_modeset_set_disp_attribute(f, &p);
	case NV_RS_KMS_CMD_GET_DISP_ATTRIBUTE:
		return nv_rs_modeset_get_disp_attribute(f, &p);
	case NV_RS_KMS_CMD_GET_DISP_ATTRIBUTE_VALID_VALUES:
		return nv_rs_modeset_get_disp_attribute_valid_values(f, &p);
	case NV_RS_KMS_CMD_QUERY_FRAMELOCK:
		return nv_rs_modeset_query_framelock(&p);
	case NV_RS_KMS_CMD_SET_FRAMELOCK_ATTRIBUTE:
		return nv_rs_modeset_set_framelock_attribute(&p);
	case NV_RS_KMS_CMD_GET_FRAMELOCK_ATTRIBUTE:
		return nv_rs_modeset_get_framelock_attribute(&p);
	case NV_RS_KMS_CMD_GET_FRAMELOCK_ATTRIBUTE_VALID_VALUES:
		return nv_rs_modeset_get_framelock_attribute_valid_values(&p);
	case NV_RS_KMS_CMD_GET_NEXT_EVENT:
		return nv_rs_modeset_get_next_event(f, &p);
	case NV_RS_KMS_CMD_DECLARE_EVENT_INTEREST:
		return nv_rs_modeset_declare_event_interest(f, &p);
	case NV_RS_KMS_CMD_CLEAR_UNICAST_EVENT:
		return nv_rs_modeset_clear_unicast_event(&p);
	case NV_RS_KMS_CMD_GET_3DVISION_DONGLE_PARAM_BYTES:
		return nv_rs_modeset_get_3dvision_dongle_param_bytes(f, &p);
	case NV_RS_KMS_CMD_SET_3DVISION_AEGIS_PARAMS:
		return nv_rs_modeset_set_3dvision_aegis_params(f, &p);
	case NV_RS_KMS_CMD_SET_LAYER_POSITION:
		return nv_rs_modeset_set_layer_position(f, &p);
	case NV_RS_KMS_CMD_FRAMEBUFFER_CONSOLE_DISABLED:
		return nv_rs_modeset_fbcon_disabled(f, &p);
	case NV_RS_KMS_CMD_GRAB_OWNERSHIP:
		return nv_rs_modeset_ownership(f, &p, true);
	case NV_RS_KMS_CMD_RELEASE_OWNERSHIP:
		return nv_rs_modeset_ownership(f, &p, false);
	case NV_RS_KMS_CMD_GRANT_PERMISSIONS:
		return nv_rs_modeset_grant_permissions(f, &p);
	case NV_RS_KMS_CMD_ACQUIRE_PERMISSIONS:
		return nv_rs_modeset_acquire_permissions(f, &p);
	case NV_RS_KMS_CMD_REVOKE_PERMISSIONS:
		return nv_rs_modeset_revoke_permissions(f, &p);
	case NV_RS_KMS_CMD_QUERY_DPY_CRC32:
		return nv_rs_modeset_query_dpy_crc32(f, &p);
	case NV_RS_KMS_CMD_REGISTER_DEFERRED_REQUEST_FIFO:
		return nv_rs_modeset_register_deferred_request_fifo(f, &p);
	case NV_RS_KMS_CMD_UNREGISTER_DEFERRED_REQUEST_FIFO:
		return nv_rs_modeset_unregister_deferred_request_fifo(f, &p);
	case NV_RS_KMS_CMD_ALLOC_SWAP_GROUP:
		return nv_rs_modeset_alloc_swap_group(f, &p);
	case NV_RS_KMS_CMD_FREE_SWAP_GROUP:
		return nv_rs_modeset_free_swap_group(f, &p);
	case NV_RS_KMS_CMD_JOIN_SWAP_GROUP:
		return nv_rs_modeset_join_swap_group(f, &p);
	case NV_RS_KMS_CMD_LEAVE_SWAP_GROUP:
		return nv_rs_modeset_leave_swap_group(f, &p);
	case NV_RS_KMS_CMD_SET_SWAP_GROUP_CLIP_LIST:
		return nv_rs_modeset_set_swap_group_clip_list(f, &p);
	case NV_RS_KMS_CMD_GRANT_SWAP_GROUP:
		return nv_rs_modeset_grant_swap_group(f, &p);
	case NV_RS_KMS_CMD_ACQUIRE_SWAP_GROUP:
		return nv_rs_modeset_acquire_swap_group(f, &p);
	case NV_RS_KMS_CMD_RELEASE_SWAP_GROUP:
		return nv_rs_modeset_release_swap_group(f, &p);
	case NV_RS_KMS_CMD_SWITCH_MUX:
		return nv_rs_modeset_switch_mux(f, &p);
	case NV_RS_KMS_CMD_GET_MUX_STATE:
		return nv_rs_modeset_get_mux_state(f, &p);
	case NV_RS_KMS_CMD_ENABLE_VBLANK_SYNC_OBJECT:
		return nv_rs_modeset_enable_vblank_sync_object(f, &p);
	case NV_RS_KMS_CMD_DISABLE_VBLANK_SYNC_OBJECT:
		return nv_rs_modeset_disable_vblank_sync_object(f, &p);
	case NV_RS_KMS_CMD_NOTIFY_VBLANK:
		return nv_rs_modeset_notify_vblank(f, &p);
	case NV_RS_KMS_CMD_SET_FLIPLOCK_GROUP:
		return nv_rs_modeset_set_fliplock_group(f, &p);
	case NV_RS_KMS_CMD_ENABLE_VBLANK_SEM_CONTROL:
		return nv_rs_modeset_enable_vblank_sem_control(f, &p);
	case NV_RS_KMS_CMD_DISABLE_VBLANK_SEM_CONTROL:
		return nv_rs_modeset_disable_vblank_sem_control(f, &p);
	case NV_RS_KMS_CMD_ACCEL_VBLANK_SEM_CONTROLS:
		return nv_rs_modeset_accel_vblank_sem_controls(f, &p);
	case NV_RS_KMS_CMD_580_CMD_63:
		return nv_rs_modeset_580_cmd_63(f, &p);
	case NV_RS_KMS_CMD_580_CMD_64:
		return nv_rs_modeset_580_cmd_64(f, &p);
	default:
		return nv_rs_modeset_headless_disp_cmd(f, &p);
	}
}

static __poll_t nv_rs_modeset_poll(struct file *file, poll_table *wait)
{
	struct nv_rs_modeset_file *f = file->private_data;
	__poll_t mask = 0;

	if (!f)
		return EPOLLERR;
	poll_wait(file, &f->event_wq, wait);
	mutex_lock(&f->lock);
	if (f->ev_head != f->ev_tail || f->unicast_event_pending)
		mask = EPOLLIN | EPOLLRDNORM;
	mutex_unlock(&f->lock);
	return mask;
}

static const struct file_operations nv_rs_modeset_fops = {
	.owner          = THIS_MODULE,
	.open           = nv_rs_modeset_open,
	.release        = nv_rs_modeset_release,
	.poll           = nv_rs_modeset_poll,
	.unlocked_ioctl = nv_rs_modeset_ioctl,
#ifdef CONFIG_COMPAT
	.compat_ioctl   = compat_ptr_ioctl,
#endif
};

static struct miscdevice nv_rs_modeset_misc = {
	.minor = MISC_DYNAMIC_MINOR,
	.name  = "nvidia-rs-modeset",
	.fops  = &nv_rs_modeset_fops,
	.mode  = 0666,
};

static struct miscdevice nv_rs_modeset_compat_misc = {
	.minor = MISC_DYNAMIC_MINOR,
	.name  = "nvidia-modeset",
	.fops  = &nv_rs_modeset_fops,
	.mode  = 0666,
};

static bool nv_rs_modeset_compat_registered;

struct nv_rs_modeset_rm_ops_layout {
	unsigned long version_string;
	u8 system_info[8];
	unsigned long alloc_stack;
	unsigned long free_stack;
	unsigned long enumerate_gpus;
	unsigned long open_gpu;
	unsigned long close_gpu;
	unsigned long op;
	unsigned long set_callbacks;
};

static const char nv_rs_modeset_version[] = "580.178.04";
static struct nv_rs_modeset_rm_ops_layout nv_rs_rm_ops;

/* Revokes every dynamic BAR1 KMS/DRM mapping on `gpu_id` before runtime teardown,
 * suspend, or PCI removal releases dynamic BAR1 PTEs. */
static void kms_revoke_dyn_bar1(u32 gpu_id)
{
	for (;;) {
		struct nv_rs_kms_device *dev, *target_dev = NULL;
		struct nv_rs_kms_mem_entry *entry, *target_entry = NULL;

		mutex_lock(&nv_rs_kms_lock);
		list_for_each_entry(dev, &nv_rs_kms_devices, link) {
			if (dev->gpu_id != gpu_id)
				continue;
			dev->bar1_revoke_epoch++;
			list_for_each_entry(entry, &dev->mem_list, link) {
				if (entry->mem.bar1_cookie && !entry->mem.bar1_zap_done) {
					entry->mem.bar1_zap_done = true;
					entry->mem.refcount++;
					dev->refcount++;
					target_dev = dev;
					target_entry = entry;
					break;
				}
			}
			if (target_entry)
				break;
		}
		mutex_unlock(&nv_rs_kms_lock);

		if (!target_entry)
			break;
		kms_zap_mem_bar1_revokers(&target_entry->mem);
		kms_free_memory(target_dev, &target_entry->mem);
		kms_close_device(target_dev);
	}
}

static int __init nv_rs_modeset_init(void)
{
	int ret;
	u32 ops_st;

	if (virtual_heads < 1 || virtual_heads > NV_RS_KMS_MAX_HEADS) {
		pr_err("nvidia_rs_modeset: virtual_heads must be between 1 and %u\n",
		       NV_RS_KMS_MAX_HEADS);
		return -EINVAL;
	}

	/* Verify RM ops handshake with nvidia_rs.ko & register hotplug/PM callbacks (#466). */
	memset(&nv_rs_rm_ops, 0, sizeof(nv_rs_rm_ops));
	nv_rs_rm_ops.version_string = (unsigned long)nv_rs_modeset_version;
	ops_st = nv_rs_modeset_get_rm_ops(&nv_rs_rm_ops);
	if (ops_st != 0)
		pr_warn("nvidia_rs_modeset: nv_rs_modeset_get_rm_ops returned 0x%x\n", ops_st);
	nv_rs_kms_wq = alloc_workqueue("nv_rs_kms_wq", WQ_HIGHPRI | WQ_UNBOUND, 0);
	if (!nv_rs_kms_wq)
		return -ENOMEM;
	nv_rs_modeset_set_callbacks(&nv_rs_ms_rm_callbacks);
	nv_rs_modeset_register_bar1_revoke(kms_revoke_dyn_bar1);

	ret = misc_register(&nv_rs_modeset_misc);
	if (ret) {
		nv_rs_modeset_register_bar1_revoke(NULL);
		nv_rs_modeset_set_callbacks(NULL);
		destroy_workqueue(nv_rs_kms_wq);
		nv_rs_kms_wq = NULL;
		return ret;
	}
	if (misc_register(&nv_rs_modeset_compat_misc) == 0)
		nv_rs_modeset_compat_registered = true;
	if (modeset_sysfs_compat && nv_rs_modeset_compat_registered &&
	    THIS_MODULE->mkobj.kobj.parent)
		nv_rs_sysfs_nvidia_modeset_linked =
			sysfs_create_link_nowarn(THIS_MODULE->mkobj.kobj.parent,
						 &THIS_MODULE->mkobj.kobj,
						 "nvidia_modeset") == 0;

	pr_info("nvidia_rs_modeset: registered /dev/nvidia-rs-modeset%s (standalone KAPI, virtual_display=%u)\n",
		nv_rs_modeset_compat_registered ? " and /dev/nvidia-modeset" : "",
		virtual_display ? 1u : 0u);
	return 0;
}

static void __exit nv_rs_modeset_exit(void)
{
	nv_rs_modeset_register_bar1_revoke(NULL);
	nv_rs_modeset_set_callbacks(NULL);
	if (nv_rs_sysfs_nvidia_modeset_linked) {
		sysfs_remove_link(THIS_MODULE->mkobj.kobj.parent, "nvidia_modeset");
		nv_rs_sysfs_nvidia_modeset_linked = false;
	}
	if (nv_rs_modeset_compat_registered) {
		misc_deregister(&nv_rs_modeset_compat_misc);
		nv_rs_modeset_compat_registered = false;
	}
	misc_deregister(&nv_rs_modeset_misc);
	if (nv_rs_kms_wq) {
		destroy_workqueue(nv_rs_kms_wq);
		nv_rs_kms_wq = NULL;
	}
	pr_info("nvidia_rs_modeset: unloaded\n");
}

module_init(nv_rs_modeset_init);
module_exit(nv_rs_modeset_exit);
MODULE_LICENSE("Dual MIT/GPL");
MODULE_DESCRIPTION("nvdriver standalone modeset & KAPI module (/dev/nvidia-rs-modeset)");
#if defined(NV_RS_HAVE_MODULE_IMPORT_NS_STR) || LINUX_VERSION_CODE >= KERNEL_VERSION(6, 13, 0)
MODULE_IMPORT_NS("DMA_BUF");
#elif LINUX_VERSION_CODE >= KERNEL_VERSION(5, 16, 0) || defined(RHEL_RELEASE_CODE)
MODULE_IMPORT_NS(DMA_BUF);
#endif
