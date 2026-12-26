import subprocess,re,sys,collections
def syms(f):
    d=collections.Counter()
    o=subprocess.run(['nm','-S','-C',f],capture_output=True,text=True).stdout
    for l in o.splitlines():
        m=re.match(r'\S+ (\S+) ([tTrRdDbB]) (.*)',l)
        if m: d[(m[2].lower(),re.sub(r'::h[0-9a-f]{16}|\[[0-9a-f]+\]','',m[3]))]+=int(m[1],16)
    return d
a,b=syms(sys.argv[1]),syms(sys.argv[2])
for k in sorted(set(a)|set(b)):
    if a[k]!=b[k] and k[0]=='t': print(a[k],b[k],k[1][:150])
