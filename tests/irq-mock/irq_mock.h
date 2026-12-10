#ifndef NV_RS_IRQ_MOCK_H
#define NV_RS_IRQ_MOCK_H
#define NV_RS_PCI_HOST_FIXTURE
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <errno.h>
#include <assert.h>
#include <string.h>
typedef uint8_t u8;
typedef uint32_t u32;typedef uint64_t u64;
typedef int irqreturn_t;
#define IRQ_NONE 0
#define IRQ_HANDLED 1
#define IRQ_WAKE_THREAD 2
#define IRQF_SHARED 1
#define IRQF_NO_AUTOEN 2
#define PCI_IRQ_MSIX 1
#define PCI_IRQ_MSI 2
#define PCI_IRQ_LEGACY 4
#define GFP_KERNEL 0
#define LINUX_VERSION_CODE 0
#define KERNEL_VERSION(a, b, c) (((a) << 16) + ((b) << 8) + (c))
#define THIS_MODULE ((void*)1)
#define READ_ONCE(x) (x)
#define WRITE_ONCE(x,v) ((x)=(v))
#define smp_load_acquire(p) (*(p))
#define smp_store_release(p,v) (*(p)=(v))
struct mutex {int unused;};
static void mutex_init(struct mutex*m){(void)m;}
static void mutex_lock(struct mutex*m){(void)m;}
static void mutex_unlock(struct mutex*m){(void)m;}
/* This standalone host fixture cannot use the kernel spinlock header. */
typedef struct { bool locked; } spinlock_t;
static void spin_lock_init(spinlock_t *lock) { lock->locked = false; }
#define spin_lock_irqsave(lock, flags) do { \
    assert(!(lock)->locked); \
    (lock)->locked = true; \
    (flags) = 0; \
} while (0)
#define spin_unlock_irqrestore(lock, flags) do { \
    assert((lock)->locked); \
    (lock)->locked = false; \
    (void)(flags); \
} while (0)
struct device {int unused;};
struct pci_dev {struct device dev;bool msix_enabled,msi_enabled;};
struct nv_rs_pci {struct pci_dev pdev;bool removed;int refs;};
static struct pci_dev*to_pci_dev(struct device*d){return (struct pci_dev*)d;}
static int module_refs,allocated_vectors,requested_handlers,syncs,enables,disables,intx_disabled;
static int fail_alloc,fail_request=-1,vector_result=2,choose_mode=PCI_IRQ_MSIX,module_available=1;
static bool runtime_kthread;
struct handler {irqreturn_t(*top)(int,void*);irqreturn_t(*thread)(int,void*);void*cookie;unsigned long flags;bool used;};
static struct handler handlers[32];
static bool try_module_get(void*m){(void)m;if(!module_available)return false;module_refs++;return true;}
static void module_put(void*m){(void)m;module_refs--;assert(module_refs>=0);}
static bool nv_rs_is_runtime_kthread(void){return runtime_kthread;}
static void pci_intx(struct pci_dev*p,int enable){(void)p;if(!enable)intx_disabled++;}
static void*kzalloc(size_t n,int f){(void)f;return calloc(1,n);}
static void kfree(void*p){free(p);}
static unsigned int rejected_modes, attempt_count;
static unsigned int attempt_flags[8], attempt_min[8], attempt_max[8];
static int pci_alloc_irq_vectors(struct pci_dev *p, int min,
                                 unsigned int max, unsigned int flags)
{
    assert(max >= 1 && attempt_count < 8);
    attempt_flags[attempt_count] = flags;
    attempt_min[attempt_count] = min;
    attempt_max[attempt_count++] = max;
    if (fail_alloc || (rejected_modes & flags))
        return -ENOSPC;
    assert(flags & choose_mode);
    p->msix_enabled = choose_mode == PCI_IRQ_MSIX;
    p->msi_enabled = choose_mode == PCI_IRQ_MSI;
    allocated_vectors = vector_result;
    return vector_result;
}

static void pci_free_irq_vectors(struct pci_dev*p){(void)p;assert(requested_handlers==0);allocated_vectors=0;}
static int pci_irq_vector(struct pci_dev*p,unsigned int i){(void)p;return 100+(int)i;}
static int request_threaded_irq(int irq,irqreturn_t(*top)(int,void*),irqreturn_t(*thread)(int,void*),unsigned long flags,const char*name,void*cookie){(void)name;int i=irq-100;if(i==fail_request)return -EBUSY;assert(!((flags&IRQF_SHARED)&&(flags&IRQF_NO_AUTOEN)));handlers[i]=(struct handler){top,thread,cookie,flags,true};requested_handlers++;return 0;}
static void synchronize_irq(int irq){(void)irq;syncs++;}
static void free_irq(int irq,void*cookie){int i=irq-100;assert(handlers[i].used&&handlers[i].cookie==cookie);handlers[i].used=false;requested_handlers--;}
static void enable_irq(int irq){assert(handlers[irq-100].used);enables++;}
static void disable_irq(int irq){assert(handlers[irq-100].used);disables++;}
#endif
