# CPU features KVM offers guests on this machine, raw.
import fcntl, struct, os
kvm = os.open('/dev/kvm', os.O_RDWR)
n = 200
buf = bytearray(struct.pack('II', n, 0) + b'\0' * 40 * n)
fcntl.ioctl(kvm, 0xC008AE05, buf)  # KVM_GET_SUPPORTED_CPUID
count = struct.unpack_from('I', buf)[0]
for i in range(count):
    f, idx, fl, a, b, c, d = struct.unpack_from('7I', buf, 8 + 40 * i)
    if f in (1, 7, 0x80000008, 0x8000000a, 0x80000021):
        print(f'RESULT leaf {f:x}.{idx} {a:08x} {b:08x} {c:08x} {d:08x}')
lst = bytearray(struct.pack('I', 300) + b'\0' * 1200)
for name, nr in (('msrs', 0xC004AE02), ('feature msrs', 0xC004AE0A)):
    m = bytearray(lst)
    try:
        fcntl.ioctl(kvm, nr, m)
        k = struct.unpack_from('I', m)[0]
        print('RESULT', name, ' '.join(f'{x:x}' for x in struct.unpack_from(f'{k}I', m, 4)))
    except OSError as e:
        print('RESULT', name, e)
print('RESULT flags', next(l for l in open('/proc/cpuinfo') if l.startswith('flags')).strip())
