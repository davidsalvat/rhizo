# runs `rhizo chat …` on a terminal, types each line when the prompt shows
import pty,os,sys,select,time,re
rh,state,words,typed=sys.argv[1],sys.argv[2],sys.argv[3].split(),sys.argv[4:]
pid,fd=pty.fork()
if pid==0: os.execv(rh,[rh,'--state',state]+words)
buf=b''; t=time.time(); end=t+1200
def out(d): sys.stdout.write(d.decode(errors='replace').replace('\r','')); sys.stdout.flush()
seen=b''
while time.time()<end:
    r,_,_=select.select([fd],[],[],1)
    if r:
        try: d=os.read(fd,65536)
        except OSError: break
        if not d: break
        out(d); seen+=d
    if re.search(rb'(\]\S*> |\[y/N\] )$',seen) or re.search(rb'\]\x1b\[0m> $',seen):
        if not typed: os.close(fd); break
        l=typed.pop(0); seen=b''
        sys.stdout.write(f'<<{time.time()-t:.1f}s>>'); os.write(fd,l.encode()+b'\n')
print('\nstatus',os.waitpid(pid,0)[1])
