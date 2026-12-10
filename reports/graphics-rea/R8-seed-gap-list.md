# R8 seed: graphics-delta steps, named from public 580.178.04 headers [S], vs the Rust RM

| kind | id | name [S] | in Rust sources |
|---|---|---|---|
| alloc | 0x5 | NV_EVENT_BUFFER_FECS_CTXSWTAG_CONTEXT_START | (short id: unchecked) |
| alloc | 0x70 | NV01_MEMORY_VIRTUAL | (short id: unchecked) |
| alloc | 0x73 | ? | (short id: unchecked) |
| alloc | 0x902d | FERMI_TWOD_A | yes |
| alloc | 0x9072 | GF100_DISP_SW | yes |
| alloc | 0x9096 | ? | yes |
| alloc | 0xa140 | KEPLER_INLINE_TO_MEMORY_B | yes |
| alloc | 0xc361 | VOLTA_USERMODE_A | yes |
| alloc | 0xc997 | ADA_A | yes |
| alloc | 0xda | NV_SEMAPHORE_SURFACE | (short id: unchecked) |
| alloc | 0xfe | NV_EVENT_BUFFER_FECS_CTXSWTAG_ENGINE_RESET | (short id: unchecked) |
| control | 0x102 | NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO | (short id: unchecked) |
| control | 0x204 | NV0000_CTRL_CMD_SYSTEM_GPS_DATA_GET_POWER_INTEGRAL | (short id: unchecked) |
| control | 0x20800123 | NV2080_CTRL_CMD_GPU_GET_ENGINES | yes |
| control | 0x20800142 | NV2080_CTRL_CMD_GPU_GET_ID | yes |
| control | 0x20800147 | NV2080_CTRL_CMD_GPU_GET_ENGINE_PARTNERLIST | yes |
| control | 0x20800301 | NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION | yes |
| control | 0x20800403 | NV2080_CTRL_CMD_TIMER_GET_TIME | yes |
| control | 0x20801206 | NV2080_CTRL_CMD_GR_GET_ZCULL_INFO | yes |
| control | 0x20801208 | NV2080_CTRL_CMD_GR_CTXSW_ZCULL_BIND | yes |
| control | 0x20801301 | NV2080_CTRL_CMD_FB_GET_INFO | yes |
| control | 0x20801315 | NV2080_CTRL_CMD_FB_GET_GPU_CACHE_INFO | yes |
| control | 0x20801320 | NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO | yes |
| control | 0x20801352 | NV2080_CTRL_CMD_FB_GET_SEMAPHORE_SURFACE_LAYOUT | yes |
| control | 0x20802a02 | NV2080_CTRL_CMD_CE_GET_CE_PCE_MASK | yes |
| control | 0x20802a03 | NV2080_CTRL_CMD_CE_GET_CAPS_V2 | yes |
| control | 0x20803d07 | NV2080_CTRL_CMD_OS_UNIX_VIDMEM_PERSISTENCE_STATUS | yes |
| control | 0x2080a0d1 | ? | yes |
| control | 0x20810107 | ? | yes |
| control | 0x216 | NV0000_CTRL_CMD_GPU_DETACH_IDS | (short id: unchecked) |
| control | 0x21b | NV0000_CTRL_CMD_GPU_GET_PCI_INFO | (short id: unchecked) |
| control | 0x275 | NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID | (short id: unchecked) |
| control | 0x301 | NV0000_CTRL_CMD_GSYNC_GET_ATTACHED_IDS | (short id: unchecked) |
| control | 0x3d05 | NV0000_CTRL_CMD_OS_UNIX_EXPORT_OBJECT_TO_FD | yes |
| control | 0x730101 | NV0073_CTRL_CMD_SYSTEM_GET_CAPS_V2 | yes |
| control | 0x801102 | NV0080_CTRL_CMD_GR_GET_CAPS | yes |
| control | 0x801104 | NV0080_CTRL_CMD_GR_GET_INFO | yes |
| control | 0x801301 | NV0080_CTRL_CMD_FB_GET_CAPS | yes |
| control | 0x801701 | NV0080_CTRL_CMD_FIFO_GET_CAPS | yes |
| control | 0x801707 | NV0080_CTRL_CMD_FIFO_GET_ENGINE_CONTEXT_PROPERTIES | yes |
| control | 0x801806 | NV0080_CTRL_CMD_DMA_ADV_SCHED_GET_VA_CAPS | yes |
| control | 0x80180d | NV0080_CTRL_CMD_DMA_GET_CAPS | yes |
| control | 0x801b01 | NV0080_CTRL_CMD_MSENC_GET_CAPS | **NO** |
| control | 0x801c02 | NV0080_CTRL_CMD_BSP_GET_CAPS_V2 | yes |
| control | 0x90960101 | NV9096_CTRL_CMD_SET_ZBC_COLOR_CLEAR | yes |
| control | 0x90960106 | NV9096_CTRL_CMD_GET_ZBC_CLEAR_TABLE_SIZE | yes |
| control | 0x90960107 | NV9096_CTRL_CMD_GET_ZBC_CLEAR_TABLE_ENTRY | yes |
| control | 0xa06f0103 | NVA06F_CTRL_CMD_GPFIFO_SCHEDULE | yes |
| control | 0xa06f0104 | NVA06F_CTRL_CMD_BIND | yes |
| control | 0xc36f010a | NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX | yes |
| control | 0xda0002 | NV_SEMAPHORE_SURFACE_CTRL_CMD_BIND_CHANNEL | yes |
| control | 0xda0006 | NV_SEMAPHORE_SURFACE_CTRL_CMD_UNBIND_CHANNEL | yes |
| ioctl:ctl | 210 | | n/a |
| ioctl:ctl | 212 | | n/a |
| ioctl:ctl | 52 | | n/a |
| ioctl:ctl | 65 | | n/a |
| ioctl:ctl | 74 | | n/a |
| ioctl:ctl | 84 | | n/a |
| ioctl:ctl | 87 | | n/a |
| ioctl:ctl | 88 | | n/a |
| ioctl:nvidia-modeset | 0 | | n/a |

1 class/control ids not found as a literal in src/nvidia/src (literal grep: a table-driven or generated hit can be missed; verify before acting).
