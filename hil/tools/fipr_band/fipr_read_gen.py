# FIPR "read the product": (a, c, 0, 0) . (b, 1, 0, 0) with c = j/128 ulp of a*b, j = -64..64.
# Where the result flips gives a*b as the adder sees it, to 1/128 ulp (or its cut).
import random, struct, sys
rng=random.Random(int(sys.argv[2]) if len(sys.argv)>2 else 5)
P=int(sys.argv[1])
rows=[]; meta=[]
while len(meta)<P:
    a=0x3F800000|rng.getrandbits(23); b=0x3F800000|rng.getrandbits(23)
    ma=(a&0x7fffff)|0x800000; mb=(b&0x7fffff)|0x800000; p=ma*mb   # value p * 2^-46
    top=p>>47                                     # product >= 2
    if p < (1<<46)+(1<<30) or (top==0 and p > (1<<47)-(1<<30)) or p > (1<<48)-(1<<30): continue
    if rng.random()<0.5: b|=0x80000000            # negative products too
    ulpexp=-23+top                                # ulp of the result is 2^ulpexp
    meta.append((a,b))
    for j in range(-64,65):
        if j==0: c=0
        else:
            # c = j * 2^(ulpexp-7), sign of the product so it moves the magnitude
            v=abs(j)*2.0**(ulpexp-7)*(-1 if (b>>31) else 1)*(1 if j>0 else -1)
            c=struct.unpack('<I',struct.pack('<f',v))[0]
        rows.append([a,c,0,0,b,0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for r in rows: f.write(struct.pack('<8I',*r))
print(len(rows))
