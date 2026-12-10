# Losses for the multiplier side's upper bits: b = 2^23 + 2^i + 1 (i = 12..22), a random.
import random, struct, sys
rng=random.Random(23)
rows=[]
for i in range(12,23):
    mb=(1<<23)|(1<<i)|1
    for _ in range(4000):
        ma=0x800000|rng.getrandbits(23)
        p=ma*mb; top=p>>47; q=p>>20; st=1<<(3+top)
        k=q//st
        if k%2==0: k+=1
        cu=k*st+(st>>1)-q-1
        cb=struct.unpack('<I',struct.pack('<f',cu*2.0**(20-46)))[0]
        rows.append([0x3F800000|(ma&0x7FFFFF),cb,0,0,0x3F800000|(mb&0x7FFFFF),0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for x in rows: f.write(struct.pack('<8I',*x))
print(len(rows))
