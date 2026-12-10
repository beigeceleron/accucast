# Bit-pattern probe: one operand a pattern with few set bits (the leading bit plus
# 2^i, or plus 2^i + 2^j), the other random; one row a product as band_gen.py (the result
# says whether the console's product is the exact one cut at bit 20 or one unit more).
#   pattern_gen.py two|three SIDE N     SIDE: a (pattern in the first vector) or b
import random, struct, sys
kind, side, N = sys.argv[1], sys.argv[2], int(sys.argv[3])
rng=random.Random(9)
pats=[]
if kind=='two':
    pats=[(1<<23)|(1<<i) for i in range(0,20)]
else:
    pats=[(1<<23)|(1<<i)|(1<<j) for i in range(0,20,3) for j in range(i+1,20,3)]
rows=[]
for pat in pats:
    for _ in range(N):
        r=0x800000|rng.getrandbits(23)
        ma,mb=(pat,r) if side=='a' else (r,pat)
        p=ma*mb; top=p>>47; q=p>>20; step=1<<(3+top)
        k=q//step
        if k%2==0: k+=1
        cu=k*step+(step>>1)-q-1
        cb=struct.unpack('<I',struct.pack('<f',cu*2.0**(20-46)))[0]
        rows.append([0x3F800000|(ma&0x7FFFFF),cb,0,0,0x3F800000|(mb&0x7FFFFF),0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for x in rows: f.write(struct.pack('<8I',*x))
print(len(rows))
