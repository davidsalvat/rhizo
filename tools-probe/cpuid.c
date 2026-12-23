/* Measurement only, never merged: the CPUID words KVM offers any VMM. */
#include <fcntl.h>
#include <linux/kvm.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
int main(void) {
  int kvm = open("/dev/kvm", O_RDWR);
  struct kvm_cpuid2 *c = calloc(1, sizeof *c + 256 * sizeof c->entries[0]);
  c->nent = 256;
  if (kvm < 0 || ioctl(kvm, KVM_GET_SUPPORTED_CPUID, c) < 0) { perror("PROBE kvm"); return 1; }
  for (unsigned i = 0; i < c->nent; i++) {
    struct kvm_cpuid_entry2 *e = &c->entries[i];
    if (e->function == 7 || e->function == 0x80000008 || e->function == 0x80000021)
      printf("PROBE kvm offers %x.%x eax=%x ebx=%x ecx=%x edx=%x\n", e->function, e->index, e->eax, e->ebx, e->ecx, e->edx);
  }
  struct { struct kvm_msrs h; struct kvm_msr_entry e; } m = {.h = {.nmsrs = 1}, .e = {.index = 0x10a}};
  if (ioctl(kvm, KVM_GET_MSRS, &m) == 1) printf("PROBE kvm offers capabilities=%llx\n", m.e.data);
  return 0;
}
