# One-row band probe (as band_gen.py) over 16384 consecutive mantissas of one operand with
# the other fixed: 8 fixed values; argv[1] = which operand is fixed ('a' or 'b').
import random, struct, sys
which=sys.argv[1]; rng=random.Random(42)
rows=[]; meta=[]
for g in range(8):
    fixed=0x800000|rng.getrandbits(23); start=0x800000|rng.getrandbits(22)
    for k in range(16384):
        v=start+k
        ma,mb=(fixed,v) if which=='a' else (v,fixed)
        p=ma*mb; top=p>>47; q=p>>20; step=1<<(3+top)
        kk=q//step
        if kk%2==0: kk+=1
        c_units=kk*step+(step>>1)-q-1
        val=c_units*2.0**(20-46)
        cbits=struct.unpack('<I',struct.pack('<f',val))[0]
        rows.append([0x3F800000|(ma&0x7FFFFF),cbits,0,0,0x3F800000|(mb&0x7FFFFF),0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for r in rows: f.write(struct.pack('<8I',*r))
print(len(rows))
