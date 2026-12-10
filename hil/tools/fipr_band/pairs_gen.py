# Adder-tree wiring probe: b (the recoded side) with two Booth digits among digits 0..8
# (the only ones whose rows reach below column 18): both +1 (b = 2^23 + 4^j + 4^k), or
# -2 at k with +1 at k+1 plus a +1 or +2 at j (b = 2^23 + 2^(2k+1) + 4^j); a random.
# One row a product, as band_gen.py.   pairs_gen.py N
import random, struct, sys
N=int(sys.argv[1]); rng=random.Random(31)
pats=[]
for j in range(9):
    for k in range(j+1,9): pats.append((1<<23)|(1<<(2*j))|(1<<(2*k)))
for k in range(9):
    for j in range(9):
        if j!=k: pats.append((1<<23)|(1<<(2*k+1))|(1<<(2*j)))
rows=[]
for pat in pats:
    for _ in range(N):
        ma=0x800000|rng.getrandbits(23); mb=pat
        p=ma*mb; top=p>>47; q=p>>20; step=1<<(3+top)
        k=q//step
        if k%2==0: k+=1
        cu=k*step+(step>>1)-q-1
        cb=struct.unpack('<I',struct.pack('<f',cu*2.0**(20-46)))[0]
        rows.append([0x3F800000|(ma&0x7FFFFF),cb,0,0,0x3F800000|(mb&0x7FFFFF),0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for x in rows: f.write(struct.pack('<8I',*x))
print(len(pats),len(rows))
