//! ISP/TSP parameter decoding: the per-polygon control words and vertices
//! the TA wrote to the parameter buffer.

use accucast_core::vram::Vram;

/// ISP/TSP instruction word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IspWord(pub u32);

impl IspWord {
    /// Depth compare mode (bits 31:29): 0 never .. 7 always.
    pub fn depth_mode(self) -> u32 {
        self.0 >> 29
    }
    /// Culling mode (bits 28:27): 0 none, 1 small, 2 negative, 3 positive.
    pub fn cull_mode(self) -> u32 {
        (self.0 >> 27) & 3
    }
    pub fn z_write_disable(self) -> bool {
        self.0 & (1 << 26) != 0
    }
    pub fn texture(self) -> bool {
        self.0 & (1 << 25) != 0
    }
    pub fn offset(self) -> bool {
        self.0 & (1 << 24) != 0
    }
    pub fn gouraud(self) -> bool {
        self.0 & (1 << 23) != 0
    }
    pub fn uv16(self) -> bool {
        self.0 & (1 << 22) != 0
    }
}

/// TSP instruction word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TspWord(pub u32);

impl TspWord {
    pub fn src_instr(self) -> u32 {
        self.0 >> 29
    }
    pub fn dst_instr(self) -> u32 {
        (self.0 >> 26) & 7
    }
    pub fn src_select(self) -> bool {
        self.0 & (1 << 25) != 0
    }
    pub fn dst_select(self) -> bool {
        self.0 & (1 << 24) != 0
    }
    pub fn fog_ctrl(self) -> u32 {
        (self.0 >> 22) & 3
    }
    pub fn color_clamp(self) -> bool {
        self.0 & (1 << 21) != 0
    }
    pub fn use_alpha(self) -> bool {
        self.0 & (1 << 20) != 0
    }
    pub fn ignore_tex_alpha(self) -> bool {
        self.0 & (1 << 19) != 0
    }
    pub fn shading_instr(self) -> u32 {
        (self.0 >> 6) & 3
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    /// 1/w as written by the TA.
    pub z: f32,
    pub u: f32,
    pub v: f32,
    /// Packed ARGB8888.
    pub base: u32,
    pub offset: u32,
}

/// One polygon as the ISP sees it: control words plus 3 (triangle) or 4
/// (quad) vertices.
#[derive(Debug, Clone)]
pub struct Poly {
    pub isp: IspWord,
    pub tsp: TspWord,
    pub tcw: u32,
    pub verts: [Vertex; 4],
    pub nverts: usize,
    /// Parameter address (32-bit path byte offset) of the header, for tags.
    pub addr: u32,
    /// Object-list "shadow" bit: two-volume polygon (or, in cheap-shadow
    /// mode, a polygon that modifier volumes darken).
    pub shadow: bool,
    /// Volume 1 parameters of a two-volume polygon.
    pub tsp1: TspWord,
    pub tcw1: u32,
    pub verts1: [Vertex; 4],
    /// An odd triangle of a strip: `verts` holds strip vertices t+1, t, t+2
    /// (the first two swapped to keep the winding).
    pub odd: bool,
}

impl Poly {
    /// This polygon shaded with its second parameter set.
    pub fn vol1(&self) -> Poly {
        Poly { tsp: self.tsp1, tcw: self.tcw1, verts: self.verts1, ..self.clone() }
    }
}

/// Number of 32-bit words a single vertex occupies for this ISP word
/// (single-volume).
pub fn vertex_words(isp: IspWord) -> u32 {
    let uv = match (isp.texture(), isp.uv16()) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => 2,
    };
    3 + uv + 1 + u32::from(isp.offset() && isp.texture())
}

fn rf(vram: &Vram, a: u32) -> f32 {
    f32::from_bits(vram.read32_32(a))
}

/// Read one vertex: x, y, z at `a`, and its colour/UV payload at `payload`
/// (both 32-bit path byte offsets).
pub fn read_vertex_at(vram: &Vram, isp: IspWord, a: u32, payload: u32) -> Vertex {
    let mut v = Vertex { x: rf(vram, a), y: rf(vram, a + 4), z: rf(vram, a + 8), ..Default::default() };
    let mut o = payload;
    if isp.texture() {
        if isp.uv16() {
            let w = vram.read32_32(o);
            v.u = f32::from_bits(w & 0xFFFF_0000);
            v.v = f32::from_bits(w << 16);
            o += 4;
        } else {
            v.u = rf(vram, o);
            v.v = rf(vram, o + 4);
            o += 8;
        }
    }
    v.base = vram.read32_32(o);
    if isp.texture() && isp.offset() {
        v.offset = vram.read32_32(o + 4);
    }
    v
}

/// Read one single-volume vertex at `a`.
pub fn read_vertex(vram: &Vram, isp: IspWord, a: u32) -> Vertex {
    read_vertex_at(vram, isp, a, a + 12)
}

/// Read vertex `i` of a polygon whose header is at `addr`: both volumes'
/// views of it (identical when `shadow` is false).
pub fn read_vertex_pair(vram: &Vram, isp: IspWord, addr: u32, skip: u32, shadow: bool, i: u32) -> (Vertex, Vertex) {
    let header = if shadow { 5 } else { 3 };
    let stride = (3 + skip * if shadow { 2 } else { 1 }) * 4;
    let a = addr + header * 4 + i * stride;
    let v0 = read_vertex_at(vram, isp, a, a + 12);
    let v1 = if shadow { read_vertex_at(vram, isp, a, a + 12 + skip * 4) } else { v0 };
    (v0, v1)
}

/// Read a polygon header + `n` vertices with a stride of `3 + skip` words
/// (`3 + 2*skip` for two-volume polygons).
///
/// `shadow` is the object-list shadow bit; `two_volume` says whether it
/// means a second parameter set (false in cheap-shadow mode, where shadowed
/// polygons are single-volume).
pub fn read_poly(
    vram: &Vram,
    addr: u32,
    skip: u32,
    shadow: bool,
    two_volume: bool,
    n: usize,
    isp_override: Option<IspWord>,
) -> Poly {
    let flag = shadow;
    let shadow = shadow && two_volume;
    let isp = isp_override.unwrap_or(IspWord(vram.read32_32(addr)));
    let tsp = TspWord(vram.read32_32(addr + 4));
    let tcw = vram.read32_32(addr + 8);
    let (tsp1, tcw1) = if shadow { (TspWord(vram.read32_32(addr + 12)), vram.read32_32(addr + 16)) } else { (tsp, tcw) };
    let mut verts = [Vertex::default(); 4];
    let mut verts1 = [Vertex::default(); 4];
    for i in 0..n {
        (verts[i], verts1[i]) = read_vertex_pair(vram, isp, addr, skip, shadow, i as u32);
    }
    Poly { isp, tsp, tcw, verts, nverts: n, addr, shadow: flag, tsp1, tcw1, verts1, odd: false }
}
