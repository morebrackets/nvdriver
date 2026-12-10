#ifndef DMA_MOCK_H
#define DMA_MOCK_H
#include "linux/types.h"
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <limits.h>
#include <assert.h>
#define BUILD_BUG_ON(x) _Static_assert(!(x),"FFI layout mismatch")
#define PAGE_SIZE 4096UL
#define GFP_KERNEL 0
#define U64_MAX UINT64_MAX
#define S64_MAX INT64_MAX
typedef struct { atomic_llong value; } atomic64_t;
typedef struct { atomic_int value; } atomic_t;
#define ATOMIC_INIT(i) { (i) }
static inline int atomic_read(const atomic_t *a){return atomic_load(&((atomic_t *)a)->value);}
static inline int atomic_inc_return(atomic_t *a){return atomic_fetch_add(&a->value,1)+1;}
static inline void atomic_dec(atomic_t *a){(void)atomic_fetch_sub(&a->value,1);}
#define ATOMIC64_INIT(v) {ATOMIC_VAR_INIT(v)}
static inline s64 atomic64_read(atomic64_t *a){return atomic_load(&a->value);}
static inline s64 atomic64_cmpxchg(atomic64_t *a,s64 old,s64 new_value){long long expected=old;atomic_compare_exchange_strong(&a->value,&expected,new_value);return (s64)expected;}
#define DMA_BIT_MASK(n) ((n)==64?UINT64_MAX:((UINT64_C(1)<<(n))-1))
#define max_t(t,a,b) ((t)(a)>(t)(b)?(t)(a):(t)(b))
#define check_add_overflow(a,b,p) __builtin_add_overflow(a,b,p)
#define is_power_of_2(n) ((n)!=0 && (((n)&((n)-1))==0))
typedef u64 dma_addr_t;
struct mutex {pthread_mutex_t value;};
static inline void mutex_init(struct mutex *m){assert(!pthread_mutex_init(&m->value,0));}
static inline void mutex_lock(struct mutex *m){assert(!pthread_mutex_lock(&m->value));}
static inline void mutex_unlock(struct mutex *m){assert(!pthread_mutex_unlock(&m->value));}
static inline void *kzalloc(size_t n,int flags){(void)flags;return calloc(1,n);}
static inline void kfree(void *p){free(p);}
struct device {u64 *dma_mask,coherent_dma_mask;unsigned refs;};
static inline struct device *get_device(struct device *d){if(d)d->refs++;return d;}
static inline void put_device(struct device *d){if(d){assert(d->refs);d->refs--;}}
struct nv_rs_pci {struct device dev;u64 mask;unsigned refs,dma_users,bits;bool removed,bus_master;};
static inline bool nv_rs_pci_get(struct nv_rs_pci *p){if(!p||!p->refs)return false;p->refs++;return true;}
static inline void nv_rs_pci_put(struct nv_rs_pci *p){assert(p->refs);p->refs--;}
static inline struct device *nv_rs_pci_device(struct nv_rs_pci *p){return &p->dev;}
static inline bool nv_rs_pci_is_removed(struct nv_rs_pci *p){return p->removed;}
static inline int nv_rs_pci_dma_acquire(struct nv_rs_pci *p,unsigned bits){if(bits<32||bits>64)return -EINVAL;if(p->removed)return -ENODEV;if(p->dma_users&&p->bits!=bits)return -EBUSY;p->bits=bits;p->mask=DMA_BIT_MASK(bits);p->dev.coherent_dma_mask=p->mask;p->dma_users++;return 0;}
static inline void nv_rs_pci_dma_release(struct nv_rs_pci *p){assert(p->dma_users);p->dma_users--;}
static int mock_quiesce_error;
#define dev_warn_ratelimited dev_warn
static inline int nv_rs_pci_quiesce_dma(struct nv_rs_pci *p){if(!p)return -EINVAL;if(p->removed)return -ENODEV;return mock_quiesce_error;}
static inline int nv_rs_pci_quiesce_retained_dma(struct nv_rs_pci *p){return p ? mock_quiesce_error : -EINVAL;}
static unsigned mock_live_allocations,mock_alloc_calls,mock_free_calls,mock_device_barriers,mock_cpu_barriers;
static bool mock_alloc_failure,mock_remove_during_allocate;
static unsigned mock_alloc_fail_at;
static bool mock_require_op_allocation,mock_op_allocation_held;
static u64 mock_address;
static void *mock_last_cpu;
static size_t mock_last_bytes;
static struct nv_rs_pci *mock_pci;
struct mock_dma_record { void *cpu; size_t bytes; dma_addr_t address; };
static struct mock_dma_record mock_dma_records[256];
static inline void *dma_alloc_coherent(struct device *d,size_t n,dma_addr_t *a,int flags){void*p;(void)d;(void)flags;assert(!mock_require_op_allocation || mock_op_allocation_held);mock_alloc_calls++;if(mock_alloc_failure || mock_alloc_calls==mock_alloc_fail_at)return NULL;p=malloc(n);if(!p)return NULL;mock_last_cpu=p;mock_last_bytes=n;memset(p,0xab,n);*a=mock_address?mock_address:(0x100000+((u64)mock_alloc_calls<<16));mock_live_allocations++;for(unsigned i=0;i<256;i++){if(!mock_dma_records[i].cpu){mock_dma_records[i]=(struct mock_dma_record){p,n,*a};break;}assert(i!=255);}if(mock_remove_during_allocate)mock_pci->removed=true;return p;}
static inline void dma_free_coherent(struct device*d,size_t n,void*p,dma_addr_t a){(void)d;(void)n;(void)a;assert(mock_live_allocations);mock_live_allocations--;mock_free_calls++;for(unsigned i=0;i<256;i++){if(mock_dma_records[i].cpu==p){mock_dma_records[i].cpu=NULL;break;}assert(i!=255);}free(p);}
#define dma_wmb() do{atomic_thread_fence(memory_order_release);mock_device_barriers++;}while(0)
static unsigned mock_full_barriers;
static unsigned mock_leak_reports,mock_leak_reported_allocations;
#define dev_warn(device,format,count) do{(void)(device);mock_leak_reports++;mock_leak_reported_allocations=(count);}while(0)
#define mb() do {atomic_thread_fence(memory_order_seq_cst);mock_full_barriers++;} while(0)
#define dma_rmb() do{atomic_thread_fence(memory_order_acquire);mock_cpu_barriers++;}while(0)
#endif

/* Model single aligned accesses; protocol ordering is asserted separately. */
#ifndef READ_ONCE
#define READ_ONCE(x) (*(volatile __typeof__(x) *)&(x))
#define WRITE_ONCE(x,v) do { (*(volatile __typeof__(x) *)&(x)) = (v); } while (0)
#endif
