#define NV_RS_DMA_HOST_FIXTURE
#include "../../kernel-open/nvidia/dma_adapter.c"
#include <stdio.h>
static unsigned assertions;
#define CHECK(x) do{assertions++;if(!(x)){fprintf(stderr,"failed line%d: %s\n",__LINE__,#x);abort();}}while(0)
static struct nv_rs_pci device;
static struct nv_rs_dma_context *open_context(void){struct nv_rs_dma_context*c=NULL;CHECK(nv_rs_dma_context_create(&device,40,&c)==0);CHECK(c!=NULL);return c;}
static void init(void){memset(&device,0,sizeof device);device.refs=1;device.mask=DMA_BIT_MASK(40);device.dev.dma_mask=&device.mask;device.dev.coherent_dma_mask=device.mask;mock_pci=&device;}
static void lifecycle(void){struct nv_rs_dma_context*c=open_context();struct nv_rs_dma_backing b,forged;struct nv_rs_dma_mapping m;CHECK(device.refs==2&&device.dma_users==1);CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==0);CHECK(b.coherent==1&&b.reserved==0&&b.cpu_token==b.token);for(size_t i=0;i<4096;i++)CHECK(((unsigned char*)c->slots[0].cpu)[i]==0);CHECK(nv_rs_dma_context_close(c)==-EBUSY);CHECK(nv_rs_dma_flush_sysmem(c,&b)==-EINVAL);CHECK(nv_rs_dma_map(c,&b,&m)==0);CHECK(nv_rs_dma_flush_sysmem(NULL,&b)==-EINVAL);CHECK(nv_rs_dma_flush_sysmem(c,&b)==0);CHECK(mock_full_barriers==1);CHECK(nv_rs_dma_map(c,&b,&m)==-EBUSY);CHECK(nv_rs_dma_release(c,&b)==-EBUSY);CHECK(nv_rs_dma_sync_device(c,&b,&m,0,4096)==0);CHECK(nv_rs_dma_sync_cpu(c,&b,&m,4095,1)==0);CHECK(mock_device_barriers==2&&mock_cpu_barriers==1);CHECK(nv_rs_dma_sync_cpu(c,&b,&m,4095,2)==-EINVAL);CHECK(nv_rs_dma_sync_device(c,&b,&m,U64_MAX,2)==-EINVAL);forged=b;forged.bytes++;CHECK(nv_rs_dma_flush_sysmem(c,&forged)==-EINVAL);CHECK(nv_rs_dma_release(c,&forged)==-EINVAL);CHECK(nv_rs_dma_unmap(c,&b,&m)==0);CHECK(nv_rs_dma_flush_sysmem(c,&b)==-EINVAL);CHECK(nv_rs_dma_unmap(c,&b,&m)==-EINVAL);CHECK(nv_rs_dma_release(c,&b)==0);CHECK(nv_rs_dma_release(c,&b)==-EINVAL);CHECK(nv_rs_dma_context_close(c)==0);CHECK(device.refs==1&&device.dma_users==0&&mock_live_allocations==0);}
static void failures(void){struct nv_rs_dma_context*c=open_context();struct nv_rs_dma_backing b;struct nv_rs_dma_mapping m;unsigned before=mock_live_allocations;CHECK(nv_rs_dma_allocate(c,0,4096,&b)==-EINVAL);CHECK(nv_rs_dma_allocate(c,4096,3,&b)==-EINVAL);mock_alloc_failure=true;CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==-ENOMEM);mock_alloc_failure=false;mock_address=1;CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==-ERANGE);mock_address=1ULL<<40;CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==-ERANGE);mock_address=0;CHECK(mock_live_allocations==before);mock_remove_during_allocate=true;CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==-ENODEV);CHECK(mock_live_allocations==before);mock_remove_during_allocate=false;device.removed=false;CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==0);device.removed=true;CHECK(nv_rs_dma_map(c,&b,&m)==-ENODEV);CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==-ENODEV);CHECK(nv_rs_dma_release(c,&b)==0);CHECK(nv_rs_dma_context_close(c)==0);device.removed=false;}
static void cpu_copy(void){struct nv_rs_dma_context*c=open_context();struct nv_rs_dma_backing b,bad;unsigned char input[4]={1,2,3,4},output[8];memset(output,0xff,sizeof output);CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==0);CHECK(nv_rs_dma_write(c,&b,4092,input,4)==0);CHECK(nv_rs_dma_read(c,&b,4092,output+2,4)==0);CHECK(output[0]==0xff&&output[1]==0xff&&output[6]==0xff&&output[7]==0xff);CHECK(!memcmp(output+2,input,4));CHECK(nv_rs_dma_write(c,&b,4093,input,4)==-EINVAL);CHECK(nv_rs_dma_read(c,&b,U64_MAX,output,2)==-EINVAL);CHECK(nv_rs_dma_read(c,&b,0,NULL,1)==-EINVAL);CHECK(nv_rs_dma_write(c,&b,4096,NULL,0)==0);CHECK(nv_rs_dma_read(c,&b,4097,NULL,0)==-EINVAL);bad=b;bad.token++;CHECK(nv_rs_dma_read(c,&bad,0,output,1)==-EINVAL);CHECK(nv_rs_dma_release(c,&b)==0);CHECK(nv_rs_dma_context_close(c)==0);}
static void cross_context(void){struct nv_rs_dma_context*a=open_context(),*b=open_context();struct nv_rs_dma_backing x,y;struct nv_rs_dma_mapping map;CHECK(nv_rs_dma_allocate(a,4096,4096,&x)==0);CHECK(nv_rs_dma_allocate(b,4096,4096,&y)==0);CHECK(x.token!=y.token);CHECK(nv_rs_dma_map(b,&x,&map)==-EINVAL);CHECK(nv_rs_dma_release(a,&y)==-EINVAL);CHECK(nv_rs_dma_flush_sysmem(a,&y)==-EINVAL);CHECK(nv_rs_dma_release(a,&x)==0);CHECK(nv_rs_dma_release(b,&y)==0);CHECK(nv_rs_dma_context_close(a)==0);CHECK(nv_rs_dma_context_close(b)==0);}
static void shared_words(void)
{
 struct nv_rs_dma_context *a=open_context(),*other=open_context();
 struct nv_rs_dma_backing b,forged;struct nv_rs_dma_mapping m,bad;u32 word=0xfeedface;
 CHECK(nv_rs_dma_allocate(a,4096,4096,&b)==0);
 memset(&m,0,sizeof m);
 CHECK(nv_rs_dma_read_word(a,&b,&m,0,&word)==-EINVAL);
 CHECK(word==0xfeedface);
 CHECK(nv_rs_dma_map(a,&b,&m)==0);
 unsigned reads=mock_cpu_barriers,writes=mock_device_barriers;
 CHECK(nv_rs_dma_write_word(a,&b,&m,4092,0x81234567)==0);
 CHECK(nv_rs_dma_read_word(a,&b,&m,4092,&word)==0);
 CHECK(word==0x81234567);
 CHECK(mock_cpu_barriers==reads && mock_device_barriers==writes);
 CHECK(nv_rs_dma_write_word(a,&b,&m,4093,0)==-EINVAL);
 CHECK(nv_rs_dma_write_word(a,&b,&m,4096,0)==-EINVAL);
 CHECK(nv_rs_dma_read_word(a,&b,&m,U64_MAX-3,&word)==-EINVAL);
 CHECK(nv_rs_dma_read_word(a,&b,&m,0,NULL)==-EINVAL);
 CHECK(nv_rs_dma_read_word(other,&b,&m,0,&word)==-EINVAL);
 forged=b;forged.bytes++;CHECK(nv_rs_dma_read_word(a,&forged,&m,0,&word)==-EINVAL);
 bad=m;bad.address++;CHECK(nv_rs_dma_write_word(a,&b,&bad,0,0)==-EINVAL);
 device.removed=true;
 CHECK(nv_rs_dma_read_word(a,&b,&m,0,&word)==-ENODEV);
 CHECK(nv_rs_dma_write_word(a,&b,&m,0,0)==-ENODEV);
 CHECK(nv_rs_dma_unmap(a,&b,&m)==0);
 CHECK(nv_rs_dma_release(a,&b)==0);
 CHECK(nv_rs_dma_context_close(a)==0);CHECK(nv_rs_dma_context_close(other)==0);
 device.removed=false;
}
static void capacity_and_generation(void){struct nv_rs_dma_context*c=open_context();struct nv_rs_dma_backing b[64],other;struct nv_rs_dma_mapping m;for(unsigned i=0;i<64;i++)CHECK(nv_rs_dma_allocate(c,4096,4096,&b[i])==0);CHECK(nv_rs_dma_allocate(c,4096,4096,&other)==-ENOSPC);CHECK(nv_rs_dma_release(c,&b[0])==0);CHECK(nv_rs_dma_allocate(c,4096,4096,&other)==0);CHECK(other.token!=b[0].token);CHECK(nv_rs_dma_map(c,&b[0],&m)==-EINVAL);CHECK(nv_rs_dma_release(c,&other)==0);for(unsigned i=1;i<64;i++)CHECK(nv_rs_dma_release(c,&b[i])==0);atomic_store(&nv_rs_dma_next_token.value,S64_MAX);CHECK(nv_rs_dma_allocate(c,4096,4096,&other)==-ENOSPC);CHECK(nv_rs_dma_context_close(c)==0);}
static void forced_close(void){struct nv_rs_dma_context*c=open_context();struct nv_rs_dma_backing a,b;struct nv_rs_dma_mapping m;unsigned freed=99,before=mock_live_allocations;CHECK(nv_rs_dma_allocate(c,4096,4096,&a)==0);CHECK(nv_rs_dma_allocate(c,8192,4096,&b)==0);CHECK(nv_rs_dma_map(c,&b,&m)==0);CHECK(nv_rs_dma_context_live(c)==2);CHECK(nv_rs_dma_context_close(c)==-EBUSY);CHECK(device.refs==2&&device.dma_users==1);nv_rs_dma_context_leaked(c);CHECK(mock_leak_reports==1&&mock_leak_reported_allocations==2);CHECK(mock_live_allocations==before+2);CHECK(nv_rs_dma_context_force_close(NULL,&freed)==-EINVAL);CHECK(nv_rs_dma_context_force_close(c,&freed)==0);CHECK(freed==2);CHECK(mock_live_allocations==before);CHECK(device.refs==1&&device.dma_users==0);c=open_context();CHECK(nv_rs_dma_context_force_close(c,NULL)==0);CHECK(device.refs==1&&device.dma_users==0);CHECK(nv_rs_dma_context_live(NULL)==0);}
static void platform_device(void)
{
 struct device dev;
 u64 mask=DMA_BIT_MASK(40);
 struct nv_rs_dma_context *c=(void*)&dev;
 struct nv_rs_dma_backing b;struct nv_rs_dma_mapping m;unsigned freed=99,before=mock_live_allocations;
 memset(&dev,0,sizeof dev);dev.dma_mask=&mask;dev.coherent_dma_mask=mask;
 CHECK(nv_rs_dma_context_create_dev(&dev,40,NULL)==-EINVAL);CHECK(dev.refs==0);
 CHECK(nv_rs_dma_context_create_dev(NULL,40,&c)==-ENODEV);CHECK(c==NULL);
 CHECK(nv_rs_dma_context_create_dev(&dev,0,&c)==-EINVAL);CHECK(c==NULL&&dev.refs==0);
 CHECK(nv_rs_dma_context_create_dev(&dev,65,&c)==-EINVAL);CHECK(dev.refs==0);
 CHECK(nv_rs_dma_context_create_dev(&dev,41,&c)==-ERANGE);CHECK(c==NULL&&dev.refs==0);
 dev.coherent_dma_mask=DMA_BIT_MASK(32);
 CHECK(nv_rs_dma_context_create_dev(&dev,40,&c)==-ERANGE);CHECK(dev.refs==0);
 dev.coherent_dma_mask=mask;dev.dma_mask=NULL;
 CHECK(nv_rs_dma_context_create_dev(&dev,40,&c)==-EINVAL);CHECK(dev.refs==0);
 dev.dma_mask=&mask;
 CHECK(nv_rs_dma_context_create_dev(&dev,40,&c)==0);CHECK(c!=NULL&&c->pci==NULL&&c->device==&dev&&dev.refs==1);
 CHECK(device.refs==1&&device.dma_users==0);
 /* A PCI removal elsewhere never affects a device-owned context. */
 device.removed=true;
 CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==0);CHECK(nv_rs_dma_map(c,&b,&m)==0);
 CHECK(nv_rs_dma_write_word(c,&b,&m,0,0x1234)==0);
 device.removed=false;
 CHECK(nv_rs_dma_context_close(c)==-EBUSY);CHECK(dev.refs==1);
 nv_rs_dma_context_leaked(c);CHECK(mock_leak_reported_allocations==1);
 CHECK(nv_rs_dma_unmap(c,&b,&m)==0);CHECK(nv_rs_dma_release(c,&b)==0);
 CHECK(nv_rs_dma_context_close(c)==0);CHECK(dev.refs==0&&mock_live_allocations==before);
 CHECK(nv_rs_dma_context_create_dev(&dev,32,&c)==0);CHECK(dev.refs==1);
 CHECK(nv_rs_dma_allocate(c,8192,4096,&b)==0);
 CHECK(nv_rs_dma_context_force_close(c,&freed)==0);CHECK(freed==1&&dev.refs==0&&mock_live_allocations==before);
 CHECK(device.refs==1&&device.dma_users==0);
}
static void atomic_compare_exchange_contract(void)
{
 atomic64_t value;
 atomic_init(&value.value, -3);
 CHECK(atomic64_cmpxchg(&value, -3, 7)==-3);
 CHECK(atomic64_read(&value)==7);
 CHECK(atomic64_cmpxchg(&value, -3, 9)==7);
 CHECK(atomic64_read(&value)==7);
 CHECK(atomic64_cmpxchg(&value, 7, INT64_MIN)==7);
 CHECK(atomic64_cmpxchg(&value, INT64_MIN, INT64_MAX)==INT64_MIN);
 CHECK(atomic64_read(&value)==INT64_MAX);
}
static void abandon_pci_on_quarantine(void)
{
 struct nv_rs_dma_context *c=NULL;struct nv_rs_dma_backing b;struct nv_rs_dma_mapping m;
 unsigned int before=mock_live_allocations,freed=99,dev_refs_before=device.dev.refs;
 CHECK(nv_rs_dma_retained_context_count()==0&&nv_rs_dma_retained_bytes()==0);
 CHECK(nv_rs_dma_context_create(&device,32,&c)==0);
 CHECK(device.refs==2&&device.dma_users==1);
 CHECK(nv_rs_dma_allocate(c,4096,4096,&b)==0);
 CHECK(nv_rs_dma_map(c,&b,&m)==0);
 /* Reclaiming a non-abandoned context must fail. */
 CHECK(nv_rs_dma_context_reclaim_abandoned(c,true,&freed)==-EINVAL);
 /* If PCIe DMA quiescence fails, abandon_pci must fail closed and retain the PCI lease. */
 mock_quiesce_error=-ETIMEDOUT;
 CHECK(nv_rs_dma_context_abandon_pci(c)==-ETIMEDOUT);
 CHECK(device.refs==2&&device.dma_users==1&&c->pci==&device&&!c->pci_abandoned);
 CHECK(device.dev.refs==dev_refs_before&&nv_rs_dma_retained_context_count()==0);
 CHECK(mock_live_allocations==before+1);
 device.removed=true;
 CHECK(nv_rs_dma_context_abandon_pci(c)==-ETIMEDOUT);
 CHECK(device.refs==2&&device.dma_users==1&&mock_live_allocations==before+1);
 mock_quiesce_error=0;
 CHECK(nv_rs_dma_context_abandon_pci(c)==0);
 device.removed=false;
 /* PCI lease released while struct device stays pinned for later verified reclamation (#1038). */
 CHECK(device.refs==1&&device.dma_users==0&&c->pci==NULL&&c->pci_abandoned);
 CHECK(device.dev.refs==dev_refs_before+1&&c->device_ref_held);
 CHECK(nv_rs_dma_retained_context_count()==1&&nv_rs_dma_retained_bytes()==4096);
 CHECK(mock_live_allocations==before+1);
 /* Idempotent second call must not underflow refs or double-count retention. */
 CHECK(nv_rs_dma_context_abandon_pci(c)==0);
 CHECK(device.refs==1&&device.dma_users==0&&device.dev.refs==dev_refs_before+1);
 CHECK(nv_rs_dma_retained_context_count()==1&&nv_rs_dma_retained_bytes()==4096);
 { struct nv_rs_dma_backing b2;
   CHECK(nv_rs_dma_allocate(c,4096,4096,&b2)==-ENODEV);
   CHECK(nv_rs_dma_unmap(c,&b,&m)==-ENODEV);
   CHECK(nv_rs_dma_release(c,&b)==-ENODEV);
   CHECK(nv_rs_dma_context_force_close(c,&freed)==-ENODEV);
   CHECK(nv_rs_dma_context_close(c)==-EBUSY);
   /* Without verified permanent isolation or confirmed Falcon stop, reclamation fails closed. */
   CHECK(nv_rs_dma_context_reclaim_abandoned(c,false,&freed)==-EBUSY);
   CHECK(mock_live_allocations==before+1&&device.dev.refs==dev_refs_before+1);
   CHECK(nv_rs_dma_retained_context_count()==1&&nv_rs_dma_retained_bytes()==4096);
   /* Once the device has left its bus (IOMMU domain torn down), reclamation refuses with -ENODEV. */
   device.dev.detached=true;
   CHECK(nv_rs_dma_context_reclaim_abandoned(c,true,&freed)==-ENODEV);
   CHECK(nv_rs_dma_reclaim_device_abandoned(&device.dev,true,&freed)==-ENODEV);
   CHECK(nv_rs_dma_retained_context_count()==1&&nv_rs_dma_retained_bytes()==4096);
   device.dev.detached=false;
 }
 /* Verified reclamation frees coherent backing BEFORE releasing struct device reference. */
 { unsigned int pinned_frees_before=mock_free_dev_refs_nonzero;
   CHECK(nv_rs_dma_context_reclaim_abandoned(c,true,&freed)==0);
   CHECK(freed==1&&mock_live_allocations==before);
   CHECK(mock_free_dev_refs_nonzero==pinned_frees_before+1);
   CHECK(device.dev.refs==dev_refs_before);
   CHECK(nv_rs_dma_retained_context_count()==0&&nv_rs_dma_retained_bytes()==0);
 }
 CHECK(device.refs==1&&device.dma_users==0);
}
static void abandon_pci_retention_bounds(void)
{
 struct nv_rs_dma_context *ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS+1]={0};
 struct nv_rs_dma_backing b;
 unsigned int i,freed=0,reclaimed_ctxs=0,before=mock_live_allocations;
 for(i=0;i<NV_RS_DMA_MAX_RETAINED_CONTEXTS;i++){
   CHECK(nv_rs_dma_context_create(&device,32,&ctxs[i])==0);
   CHECK(nv_rs_dma_allocate(ctxs[i],4096,4096,&b)==0);
   CHECK(nv_rs_dma_context_abandon_pci(ctxs[i])==0);
 }
 CHECK(nv_rs_dma_retained_context_count()==NV_RS_DMA_MAX_RETAINED_CONTEXTS);
 CHECK(nv_rs_dma_retained_bytes()==(u64)NV_RS_DMA_MAX_RETAINED_CONTEXTS*4096ULL);
 /* One more context must fail closed with -ENOSPC and keep its PCI lease intact. */
 CHECK(nv_rs_dma_context_create(&device,32,&ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS])==0);
 CHECK(nv_rs_dma_allocate(ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS],4096,4096,&b)==0);
 CHECK(nv_rs_dma_context_abandon_pci(ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS])==-ENOSPC);
 CHECK(device.refs==2&&device.dma_users==1&&!ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS]->pci_abandoned);
 /* Reclaiming one earlier abandoned context frees a retention slot so abandonment succeeds. */
 CHECK(nv_rs_dma_context_reclaim_abandoned(ctxs[0],true,&freed)==0&&freed==1);
 CHECK(nv_rs_dma_retained_context_count()==NV_RS_DMA_MAX_RETAINED_CONTEXTS-1);
 CHECK(nv_rs_dma_context_abandon_pci(ctxs[NV_RS_DMA_MAX_RETAINED_CONTEXTS])==0);
 CHECK(device.refs==1&&device.dma_users==0);
 CHECK(nv_rs_dma_retained_context_count()==NV_RS_DMA_MAX_RETAINED_CONTEXTS);
 /* Device-wide production recovery (invoked on PCI .remove() while IOMMU is intact)
  * reclaims every abandoned context owned by this device and restores full quota. */
 CHECK(nv_rs_dma_reclaim_device_abandoned(&device.dev,false,&reclaimed_ctxs)==-EBUSY);
 CHECK(nv_rs_dma_reclaim_device_abandoned(&device.dev,true,&reclaimed_ctxs)==0&&reclaimed_ctxs==NV_RS_DMA_MAX_RETAINED_CONTEXTS);
 CHECK(nv_rs_dma_retained_context_count()==0&&nv_rs_dma_retained_bytes()==0);
 CHECK(mock_live_allocations==before&&device.dev.refs==0);
 /* Byte ceiling enforcement: filling near NV_RS_DMA_MAX_RETAINED_BYTES rejects overflow with -ENOSPC. */
 nv_rs_dma_retained_bytes_total=NV_RS_DMA_MAX_RETAINED_BYTES-4096;
 CHECK(nv_rs_dma_context_create(&device,32,&ctxs[0])==0);
 CHECK(nv_rs_dma_allocate(ctxs[0],8192,4096,&b)==0);
 CHECK(nv_rs_dma_context_abandon_pci(ctxs[0])==-ENOSPC);
 CHECK(device.refs==2&&device.dma_users==1&&!ctxs[0]->pci_abandoned);
 CHECK(nv_rs_dma_context_force_close(ctxs[0],&freed)==0&&freed==1);
 nv_rs_dma_retained_bytes_total=0;
 CHECK(device.refs==1&&device.dma_users==0&&mock_live_allocations==before);
}
int main(void){atomic_compare_exchange_contract();init();lifecycle();failures();cross_context();cpu_copy();shared_words();forced_close();platform_device();CHECK(device.refs==1&&device.dma_users==0&&mock_live_allocations==0);abandon_pci_on_quarantine();abandon_pci_retention_bounds();capacity_and_generation();CHECK(device.refs==1&&device.dma_users==0&&mock_live_allocations==0);printf("DMA actual C adapter fixture: %u checks passed; allocations=%u frees=%u\n",assertions,mock_alloc_calls,mock_free_calls);return 0;}
