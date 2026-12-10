# Fine thresholds for b = 1 + 2^(i-23) (the multiplier side): a chosen so the product's
# cut bits are 0x80000 + d, d stepped from -0x1000 to 0x24000 (as fine as 2^i allows),
# a's other bits random. One row a product, as band_gen.py.
import random, struct, sys
rng=random.Random(17)
rows=[]
for i in range(0,20):
    mb=(1<<23)|(1<<i)
    step=max(1<<i, 0x100)
    for d in range(-0x1000, 0x24000, step):
        L=(0x80000+d)&0xFFFFF
        if L % (1<<i): continue
        lowa=L>>i                        # a's low (20-i) bits
        hi=rng.getrandbits(23-(20-i)) if i>0 else rng.getrandbits(3)
        ma=(1<<23)|((hi<<(20-i))&0x7FFFFF)|lowa
        p=ma*mb
        if (p&0xFFFFF)!=L: continue
        top=p>>47; q=p>>20; st=1<<(3+top)
        k=q//st
        if k%2==0: k+=1
        cu=k*st+(st>>1)-q-1
        cb=struct.unpack('<I',struct.pack('<f',cu*2.0**(20-46)))[0]
        rows.append([0x3F800000|(ma&0x7FFFFF),cb,0,0,0x3F800000|(mb&0x7FFFFF),0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for x in rows: f.write(struct.pack('<8I',*x))
print(len(rows))
