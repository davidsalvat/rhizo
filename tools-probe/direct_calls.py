# Rewrites `call *slot(%rip)` / `jmp *slot(%rip)` whose slot is constant into direct ones (proof of feasibility).
import sys,re,struct,subprocess
f,dis,out=sys.argv[1:]
b=bytearray(open(f,'rb').read()); seg=[]
for l in subprocess.run(['readelf','-lW',f],capture_output=True,text=True).stdout.splitlines():
    p=l.split()
    if p and p[0]=='LOAD': seg.append((int(p[2],16),int(p[1],16),int(p[4],16)))
def off(v):
    for va,o,s in seg:
        if va<=v<va+s: return o+v-va
n={'call':0,'jmp':0}
for l in open(dis):
    m=re.match(r'([0-9a-f]+):\s+(call|jmp)\s+\*-?0x[0-9a-f]+\(%rip\)\s+# ([0-9a-f]+)',l)
    if not m: continue
    a,op,s=int(m[1],16),m[2],int(m[3],16); o=off(a); t=struct.unpack_from('<Q',b,off(s))[0]
    assert b[o:o+2]==(b'\xff\x15' if op=='call' else b'\xff\x25'),hex(a)
    b[o:o+6]=(b'\x67\xe8' if op=='call' else b'\x67\xe9')+struct.pack('<i',t-(a+6)); n[op]+=1
open(out,'wb').write(b); print(n)
