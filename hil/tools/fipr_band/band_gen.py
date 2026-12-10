# One row per product: FIPR (a, c, 0, 0).(b, 1, 0, 0) with c placed so the result shows
# whether the console's product is the exact one cut at bit 20 (unit u) or u + 1.
# Products are drawn with their cut bits (low 20) in the band 0x88000..0xD8000.
import random, struct, sys
sys.path.insert(0,'/tmp/claude-1000/s/226430395680/scratchpad')
N=int(sys.argv[1]); rng=random.Random(int(sys.argv[2]))
rows=[]
while len(rows)<N:
    ma=0x800000|rng.getrandbits(23); mb=0x800000|rng.getrandbits(23); p=ma*mb
    low=p&0xFFFFF
    if not (0x88000<=low<0xD8000): continue
    top=p>>47
    # unit u = 2^20 in product units; result ulp = 2^(23+top). Sum in adder units:
    # S = (p>>20) [+1] + c_units. Result = round(S * 2^20 / 2^(23+top)).
    # choose c_units so that S_without = k*2^(3+top) + 2^(2+top) - 1 (just below half), S_with = half -> differ.
    # (+1 makes it exactly half: ties-even would hide it, so aim at half-1 -> half+0? use two below)
    q=p>>20; step=1<<(3+top)
    k=q//step
    if k%2==0: k+=1                          # a tie there rounds up (to even)
    target=k*step + (step>>1)                # a halfway point in adder units
    c_units=target-q                           # with +1: S = half+1 (rounds up); without: half (tie -> even)
    # avoid tie ambiguity: make without = half-1 instead
    c_units-=1
    if rng.random()<0.5: neg=1
    else: neg=0
    # c value = c_units * 2^20 * 2^-46 (exponents 127 -> value units)  ; c must be exact float
    if c_units==0: continue
    v=c_units*2.0**(20-46)
    cbits=struct.unpack('<I',struct.pack('<f',v if not neg else -v))[0]
    a=0x3F800000|(ma&0x7FFFFF); b=(0x3F800000|(mb&0x7FFFFF))|(neg<<31)
    rows.append([a,cbits,0,0,b,0x3F800000,0,0])
with open('hil/out/fp_sweep/sweep_in.bin','wb') as f:
    f.write(struct.pack('<3I',2,len(rows),0))
    for r in rows: f.write(struct.pack('<8I',*r))
print(len(rows))
