// SPDX-License-Identifier: MIT
/* Export all nv_rs_modeset_* Rust FFI entry points from nvidia_rs.ko.
 *
 * Keeping these in the nv_rs_* namespace avoids colliding with stock nvidia.ko's
 * nvidia_get_rm_ops export during host Dual-GPU Parity runs, while allowing the
 * standalone nvidia_rs_modeset_bridge.ko module to expose nvidia_get_rm_ops with
 * the exact 580.178.04 C prototype and CONFIG_MODVERSIONS CRC to stock
 * nvidia-modeset.ko and nvidia-drm.ko. */
#include <linux/dma-mapping.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/slab.h>
#include <linux/types.h>

#include "../nvidia-modeset/nv_rs_kms_abi.h"

struct nv_rs_modeset_dma_handle {
	struct pci_dev *pdev;
	void *cpu_va;
	dma_addr_t dma_addr;
	size_t size;
};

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
extern u32 nv_rs_modeset_dispatch_irq(u32 kind, u32 gpu_id, u32 head_or_dpy,
                                      u32 extra_unplug_mask);
extern int nv_rs_modeset_vram_alloc(u32 gpu_id, u64 size, u64 align, u32 flags,
                                    struct nv_rs_modeset_vram_alloc *out);
extern void nv_rs_modeset_vram_free(u32 gpu_id, u64 token);
extern int nv_rs_modeset_vram_bar1_info(u32 gpu_id, u64 vram_offset, u64 size,
                                        u64 *out_bar1_phys);
extern int nv_rs_modeset_bar1_map(u32 gpu_id, u64 vram_offset, u64 size,
                                  u64 *out_bar1_phys, u64 *out_cookie);
extern void nv_rs_modeset_bar1_unmap(u32 gpu_id, u64 cookie);
extern int nv_rs_modeset_query_rm_mem(u32 h_client, u32 h_memory,
                                      struct nv_rs_modeset_vram_alloc *out);
extern int nv_rs_modeset_acquire_rm_sysmem_pages(u32 h_client, u32 h_memory,
                                                 struct page ***out_pages,
                                                 u32 *out_page_count,
                                                 u64 *out_size,
                                                 u64 *out_pin_token);
extern u32 nv_rs_modeset_gsp_register_mem(u32 gpu_id, u32 h_client,
                                          u32 h_device, u32 h_memory,
                                          u32 h_class, u64 phys_addr,
                                          u64 size, u32 pte_kind, u32 flags);
extern u32 nv_rs_modeset_gsp_alloc_ctxdma(u32 gpu_id, u32 h_client,
                                          u32 h_device, u32 h_subdevice,
                                          u32 h_ctxdma, u32 h_memory,
                                          u32 flags, u64 offset, u64 limit);
extern u32 nv_rs_modeset_gsp_bind_ctxdma(u32 gpu_id, u32 h_client,
                                         u32 h_channel, u32 h_ctxdma);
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
extern int nv_rs_nvkms_mode_from_edid(const u8 *edid, u32 edid_len, u32 mode_index, void *out_timing);
extern int nv_rs_nvkms_mode_validate(const void *timing, u32 max_w, u32 max_h, u32 max_pclk_khz);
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
extern int nv_rs_nvkms_perm_revoke_expl(u64 owner_file_id, u32 rm_device_id, u32 perm_type,
                                        const u8 *payload);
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
extern int nv_rs_nvkms_decode_crc32_notifier(const u32 *words, u32 *comp_out, u32 *rg_out, u32 *out_out);
extern void nv_rs_nvkms_state_rel_dev(u64 file_id, u32 device_handle);
extern void nv_rs_nvkms_state_rel_file(u64 file_id);
extern int nv_rs_drm_validate_gem_alloc_nvkms(u8 modeset_enabled, u16 pad0, u32 pad1,
                                              u64 memory_size, u64 page_size,
                                              u64 *out_aligned_size);
extern int nv_rs_drm_validate_gem_import_userspace(u64 address, u64 size, u64 page_size,
                                                   u64 *out_pages_count);
extern int nv_rs_drm_validate_semsurf_fence_ctx_create(u8 modeset_enabled, u32 pad,
                                                       u64 nvkms_params_ptr,
                                                       u64 nvkms_params_size);
extern int nv_rs_drm_validate_semsurf_fence_create(u8 modeset_enabled, u32 pad, u32 ctx_type);
extern int nv_rs_drm_validate_semsurf_fence_wait(u8 modeset_enabled, s32 fd, u64 pre_wait_value,
                                                 u64 post_wait_value, u32 ctx_type);
extern int nv_rs_drm_validate_semsurf_fence_attach(u8 modeset_enabled, u8 target_present,
                                                   u32 ctx_type);
extern int nv_rs_drm_validate_gem_import_nvkms(u8 modeset_enabled, u64 mem_size,
                                               u64 nvkms_params_ptr, u64 nvkms_params_size,
                                               u64 page_size, u64 *out_aligned_size);
extern int nv_rs_drm_validate_gem_export_nvkms(u8 modeset_enabled, u32 pad, u32 obj_type,
                                               u64 nvkms_params_ptr, u64 nvkms_params_size);
extern int nv_rs_drm_validate_gem_export_dmabuf(u8 modeset_enabled, u32 pad, u32 obj_type,
                                                u64 nvkms_params_ptr, u64 nvkms_params_size);
extern int nv_rs_drm_validate_prime_fence_ctx_create(u8 modeset_enabled, u32 index, u64 size,
                                                     u64 import_ptr, u64 import_size,
                                                     u64 event_ptr, u64 event_size);
extern int nv_rs_drm_validate_gem_prime_fence_attach(u8 modeset_enabled, u32 pad,
                                                     u8 target_present, u32 ctx_type);

int nv_rs_modeset_dma_alloc(u32 gpu_id, u64 size,
                            struct nv_rs_modeset_dma_buf *out);
void nv_rs_modeset_dma_free(struct nv_rs_modeset_dma_buf *buf);

int nv_rs_modeset_dma_alloc(u32 gpu_id, u64 size,
                            struct nv_rs_modeset_dma_buf *out)
{
	struct pci_dev *pdev;
	struct nv_rs_modeset_dma_handle *h;
	dma_addr_t dma_addr = 0;
	void *cpu_va;
	size_t aligned_size;

	if (!out || size == 0 || size > (64ULL << 20))
		return -EINVAL;
	memset(out, 0, sizeof(*out));

	aligned_size = (size_t)PAGE_ALIGN(size);
	if (aligned_size == 0)
		return -EINVAL;

	pdev = pci_get_domain_bus_and_slot((int)((gpu_id >> 16) & 0xffffU),
					   (gpu_id >> 8) & 0xffU,
					   PCI_DEVFN(gpu_id & 0xffU, 0));
	if (!pdev)
		return -ENODEV;

	h = kzalloc(sizeof(*h), GFP_KERNEL);
	if (!h) {
		pci_dev_put(pdev);
		return -ENOMEM;
	}

	cpu_va = dma_alloc_coherent(&pdev->dev, aligned_size, &dma_addr,
				    GFP_KERNEL | __GFP_ZERO);
	if (!cpu_va) {
		kfree(h);
		pci_dev_put(pdev);
		return -ENOMEM;
	}

	h->pdev = pdev;
	h->cpu_va = cpu_va;
	h->dma_addr = dma_addr;
	h->size = aligned_size;

	out->cpu_va = cpu_va;
	out->dma_addr = (u64)dma_addr;
	out->size = (u64)aligned_size;
	out->os_handle = h;
	return 0;
}

void nv_rs_modeset_dma_free(struct nv_rs_modeset_dma_buf *buf)
{
	struct nv_rs_modeset_dma_handle *h;

	if (!buf || !buf->os_handle)
		return;
	h = (struct nv_rs_modeset_dma_handle *)buf->os_handle;
	buf->os_handle = NULL;
	buf->cpu_va = NULL;
	buf->dma_addr = 0;
	buf->size = 0;
	if (h->pdev && h->cpu_va && h->size)
		dma_free_coherent(&h->pdev->dev, h->size, h->cpu_va,
				  h->dma_addr);
	if (h->pdev)
		pci_dev_put(h->pdev);
	kfree(h);
}

EXPORT_SYMBOL(nv_rs_modeset_get_rm_ops);
EXPORT_SYMBOL(nv_rs_modeset_alloc_stack);
EXPORT_SYMBOL(nv_rs_modeset_free_stack);
EXPORT_SYMBOL(nv_rs_modeset_enumerate_gpus);
EXPORT_SYMBOL(nv_rs_modeset_open_gpu);
EXPORT_SYMBOL(nv_rs_modeset_close_gpu);
EXPORT_SYMBOL(nv_rs_modeset_op);
EXPORT_SYMBOL(nv_rs_modeset_set_callbacks);
EXPORT_SYMBOL(nv_rs_modeset_query_gpu_caps);
EXPORT_SYMBOL(nv_rs_modeset_register_irq_callback);
EXPORT_SYMBOL(nv_rs_modeset_unregister_irq_callback);
EXPORT_SYMBOL(nv_rs_modeset_dispatch_irq);
EXPORT_SYMBOL(nv_rs_modeset_vram_alloc);
EXPORT_SYMBOL(nv_rs_modeset_vram_free);
EXPORT_SYMBOL(nv_rs_modeset_vram_bar1_info);
EXPORT_SYMBOL(nv_rs_modeset_bar1_map);
EXPORT_SYMBOL(nv_rs_modeset_bar1_unmap);
EXPORT_SYMBOL(nv_rs_modeset_query_rm_mem);
EXPORT_SYMBOL(nv_rs_modeset_acquire_rm_sysmem_pages);
EXPORT_SYMBOL(nv_rs_modeset_dma_alloc);
EXPORT_SYMBOL(nv_rs_modeset_dma_free);
EXPORT_SYMBOL(nv_rs_modeset_gsp_register_mem);
EXPORT_SYMBOL(nv_rs_modeset_gsp_alloc_ctxdma);
EXPORT_SYMBOL(nv_rs_modeset_gsp_bind_ctxdma);
EXPORT_SYMBOL(nv_rs_nvkms_param_size_580);
EXPORT_SYMBOL(nv_rs_nvkms_validate_alloc_device);
EXPORT_SYMBOL(nv_rs_nvkms_validate_event_interest);
EXPORT_SYMBOL(nv_rs_nvkms_validate_alloc_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_free_device);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_disp);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_framelock);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_next_event);
EXPORT_SYMBOL(nv_rs_nvkms_validate_free_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_ownership_grab);
EXPORT_SYMBOL(nv_rs_nvkms_ownership_release);
EXPORT_SYMBOL(nv_rs_nvkms_ownership_is_owner);
EXPORT_SYMBOL(nv_rs_nvkms_ownership_release_device);
EXPORT_SYMBOL(nv_rs_nvkms_ownership_release_file);
EXPORT_SYMBOL(nv_rs_nvkms_surface_register);
EXPORT_SYMBOL(nv_rs_nvkms_surface_unregister);
EXPORT_SYMBOL(nv_rs_nvkms_surface_grant);
EXPORT_SYMBOL(nv_rs_nvkms_surface_grant_rm_device);
EXPORT_SYMBOL(nv_rs_nvkms_surface_acquire);
EXPORT_SYMBOL(nv_rs_nvkms_surface_release);
EXPORT_SYMBOL(nv_rs_nvkms_surface_release_device);
EXPORT_SYMBOL(nv_rs_nvkms_surface_release_file);
EXPORT_SYMBOL(nv_rs_nvkms_surface_pop_reaped_backing);
EXPORT_SYMBOL(nv_rs_nvkms_validate_fbcon_disabled_userspace);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_cursor_image);
EXPORT_SYMBOL(nv_rs_nvkms_validate_move_cursor);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_lut);
EXPORT_SYMBOL(nv_rs_nvkms_validate_check_lut_notifier);
EXPORT_SYMBOL(nv_rs_nvkms_validate_idle_base_channel);
EXPORT_SYMBOL(nv_rs_nvkms_validate_declare_dynamic_dpy_interest);
EXPORT_SYMBOL(nv_rs_nvkms_validate_grant_permissions);
EXPORT_SYMBOL(nv_rs_nvkms_validate_acquire_permissions);
EXPORT_SYMBOL(nv_rs_nvkms_validate_revoke_permissions);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_dpy_crc32);
EXPORT_SYMBOL(nv_rs_nvkms_validate_join_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_leave_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_swap_group_clip_list);
EXPORT_SYMBOL(nv_rs_nvkms_validate_enable_vblank_sync_object);
EXPORT_SYMBOL(nv_rs_nvkms_validate_disable_vblank_sync_object);
EXPORT_SYMBOL(nv_rs_nvkms_validate_notify_vblank);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_connector_static_data);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_connector_dynamic_data);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_dpy_static_data);
EXPORT_SYMBOL(nv_rs_nvkms_validate_query_dpy_dynamic_data);
EXPORT_SYMBOL(nv_rs_nvkms_validate_mode_index);
EXPORT_SYMBOL(nv_rs_nvkms_validate_mode);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_mode);
EXPORT_SYMBOL(nv_rs_nvkms_validate_flip);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_dpy_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_dpy_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_dpy_attribute_valid_values);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_disp_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_disp_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_disp_attribute_valid_values);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_framelock_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_framelock_attribute);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_framelock_attr_valid_values);
EXPORT_SYMBOL(nv_rs_nvkms_validate_clear_unicast_event);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_3dvision_dongle_param_bytes);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_3dvision_aegis_params);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_layer_position);
EXPORT_SYMBOL(nv_rs_nvkms_validate_register_deferred_request_fifo);
EXPORT_SYMBOL(nv_rs_nvkms_validate_unregister_deferred_request_fifo);
EXPORT_SYMBOL(nv_rs_nvkms_validate_grant_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_acquire_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_release_swap_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_switch_mux);
EXPORT_SYMBOL(nv_rs_nvkms_validate_get_mux_state);
EXPORT_SYMBOL(nv_rs_nvkms_validate_set_fliplock_group);
EXPORT_SYMBOL(nv_rs_nvkms_validate_enable_vblank_sem_control);
EXPORT_SYMBOL(nv_rs_nvkms_validate_disable_vblank_sem_control);
EXPORT_SYMBOL(nv_rs_nvkms_validate_accel_vblank_sem_controls);
EXPORT_SYMBOL(nv_rs_nvkms_validate_580_cmd_63);
EXPORT_SYMBOL(nv_rs_nvkms_validate_580_cmd_64);
EXPORT_SYMBOL(nv_rs_nvkms_mode_from_edid);
EXPORT_SYMBOL(nv_rs_nvkms_mode_validate);
EXPORT_SYMBOL(nv_rs_nvkms_edid_name);
EXPORT_SYMBOL(nv_rs_nvkms_surface_exists);
EXPORT_SYMBOL(nv_rs_nvkms_validate_flip_580);
EXPORT_SYMBOL(nv_rs_nvkms_event_interest_ok);
EXPORT_SYMBOL(nv_rs_nvkms_perm_grant);
EXPORT_SYMBOL(nv_rs_nvkms_perm_grant_rm_dev);
EXPORT_SYMBOL(nv_rs_nvkms_perm_acquire);
EXPORT_SYMBOL(nv_rs_nvkms_perm_commit);
EXPORT_SYMBOL(nv_rs_nvkms_perm_rollback);
EXPORT_SYMBOL(nv_rs_nvkms_perm_revoke_expl);
EXPORT_SYMBOL(nv_rs_nvkms_perm_revoke);
EXPORT_SYMBOL(nv_rs_nvkms_perm_has);
EXPORT_SYMBOL(nv_rs_nvkms_fifo_register);
EXPORT_SYMBOL(nv_rs_nvkms_fifo_unregister);
EXPORT_SYMBOL(nv_rs_nvkms_sg_alloc);
EXPORT_SYMBOL(nv_rs_nvkms_sg_free);
EXPORT_SYMBOL(nv_rs_nvkms_sg_grant);
EXPORT_SYMBOL(nv_rs_nvkms_sg_grant_rm_dev);
EXPORT_SYMBOL(nv_rs_nvkms_sg_acquire);
EXPORT_SYMBOL(nv_rs_nvkms_sg_commit);
EXPORT_SYMBOL(nv_rs_nvkms_sg_rollback);
EXPORT_SYMBOL(nv_rs_nvkms_sg_release);
EXPORT_SYMBOL(nv_rs_nvkms_sg_join);
EXPORT_SYMBOL(nv_rs_nvkms_sg_leave);
EXPORT_SYMBOL(nv_rs_nvkms_sg_set_clip);
EXPORT_SYMBOL(nv_rs_nvkms_dpy_attr_set);
EXPORT_SYMBOL(nv_rs_nvkms_dpy_attr_get);
EXPORT_SYMBOL(nv_rs_nvkms_dpy_attr_valid);
EXPORT_SYMBOL(nv_rs_nvkms_disp_attr_set);
EXPORT_SYMBOL(nv_rs_nvkms_disp_attr_get);
EXPORT_SYMBOL(nv_rs_nvkms_disp_attr_valid);
EXPORT_SYMBOL(nv_rs_nvkms_vblank_sync_en);
EXPORT_SYMBOL(nv_rs_nvkms_vblank_sync_dis);
EXPORT_SYMBOL(nv_rs_nvkms_vblank_sem_en);
EXPORT_SYMBOL(nv_rs_nvkms_vblank_sem_dis);
EXPORT_SYMBOL(nv_rs_nvkms_vblank_sem_accel);
EXPORT_SYMBOL(nv_rs_nvkms_fliplock_set);
EXPORT_SYMBOL(nv_rs_nvkms_mux_switch);
EXPORT_SYMBOL(nv_rs_nvkms_mux_get);
EXPORT_SYMBOL(nv_rs_nvkms_cmd64_mark);
EXPORT_SYMBOL(nv_rs_nvkms_decode_crc32_notifier);
EXPORT_SYMBOL(nv_rs_nvkms_state_rel_dev);
EXPORT_SYMBOL(nv_rs_nvkms_state_rel_file);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_alloc_nvkms);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_import_userspace);
EXPORT_SYMBOL(nv_rs_drm_validate_semsurf_fence_ctx_create);
EXPORT_SYMBOL(nv_rs_drm_validate_semsurf_fence_create);
EXPORT_SYMBOL(nv_rs_drm_validate_semsurf_fence_wait);
EXPORT_SYMBOL(nv_rs_drm_validate_semsurf_fence_attach);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_import_nvkms);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_export_nvkms);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_export_dmabuf);
EXPORT_SYMBOL(nv_rs_drm_validate_prime_fence_ctx_create);
EXPORT_SYMBOL(nv_rs_drm_validate_gem_prime_fence_attach);
