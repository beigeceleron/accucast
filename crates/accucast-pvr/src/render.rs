//! `STARTRENDER` on the GPU: [`prep`](crate::prep) on the CPU, `shaders/render.comp`
//! per pixel, the framebuffer written into the VRAM image as the console writes it
//! ([`fbw`](crate::fbw)).

use crate::gpu::{Buffer, Gpu, Kernel, SETS};
use crate::prep::{self, Prepared};
use crate::shaders;
use anyhow::Result;
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::{Changed, Span, VRAM_SIZE, Vram, spans};
use std::time::{Duration, Instant};

/// The shader's storage buffers (render.comp's bindings).
const NBUF: usize = 11;

/// Chains per dispatch in parallel mode (all in one submission).
const BATCH: u32 = 1 << 20;

/// Tile rows per workgroup (`ROWS` in render.comp): a tile is TILE_PARTS workgroups.
/// ACCUCAST_VK_ROWS overrides it for an experimental build given by ACCUCAST_VK_SPV.
fn tile_parts() -> u32 {
    32 / std::env::var("ACCUCAST_VK_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(8u32)
}

/// The buffers of one frame, apart from VRAM: there are two sets of them, so that a
/// frame's can be filled while the frame before is still being drawn from the other.
#[derive(Default)]
struct Slot {
    /// The shader's bindings 1 to 10 (0 is VRAM: [`Renderer::vram`]), kept from frame to
    /// frame and grown when a frame needs more.
    bufs: Vec<Option<Buffer>>,
    /// isp_soft.comp's input.
    isp_in: Option<Buffer>,
    /// The pages of VRAM a frame begun behind another brings, on their way to the
    /// device's copy (which the frame ahead still reads).
    stage: Option<Buffer>,
    /// The framebuffer as the frame left it, read back.
    back: Option<Buffer>,
}

/// A frame between [`Renderer::begin`] and [`Renderer::end`].
pub struct Flight {
    id: u64,
    slot: usize,
    p: Prepared,
    /// The frame it was begun behind.
    behind: Option<u64>,
    /// All of its work, handed to the GPU as one submission (`None`: its work is done
    /// step by step in [`Renderer::end`], each step waited for).
    sent: Option<(crate::gpu::Flight, Instant)>,
    prep_time: Duration,
    upload: Duration,
}

pub struct Renderer {
    // Declared before `gpu`: dropped first.
    kernel: Kernel,
    /// render.comp's SOFT build, for the chains the fast one cannot take, and
    /// isp_soft.comp, which computes the ISP of the list entries with a slot for it.
    /// Built on a thread of their own (the SOFT build takes the driver over a minute
    /// the first time, before its shader cache has it), and joined when a frame first
    /// needs them.
    soft: std::cell::RefCell<Soft>,
    /// Whether the device's copy of VRAM is the image the last render left: so once one
    /// has run to its end, until the next begins.
    kept: std::cell::Cell<bool>,
    /// The device's copy of VRAM (binding 0).
    vram: std::cell::RefCell<Option<Buffer>>,
    slots: [std::cell::RefCell<Slot>; SETS],
    /// Which slot the next frame takes (they take turns), and whether each is a frame's
    /// that has not ended.
    turn: std::cell::Cell<usize>,
    busy: [std::cell::Cell<bool>; SETS],
    /// The bytes the last render to run to its end could write, and the slot whose
    /// `back` has them as it left them: what the next frame's image may still lack
    /// ([`Renderer::fill_hole`]).
    last: std::cell::Cell<Option<(Span, usize)>>,
    /// Readback for the Y scaler's line buffer.
    lines_back: std::cell::RefCell<Option<Buffer>>,
    /// The frames begun so far, the last of them that failed, and when the GPU ended
    /// the last one's work.
    begun: std::cell::Cell<u64>,
    failed: std::cell::Cell<Option<u64>>,
    fenced: std::cell::Cell<Option<Instant>>,
    /// Whether a frame's work goes to the GPU as one submission where it can
    /// (not `ACCUCAST_RENDER_AHEAD=0`): the frame after it can then be handed over
    /// behind it ([`Renderer::begin`]).
    pub one: std::cell::Cell<bool>,
    /// `ACCUCAST_RENDER_CHECK`: after a frame with none behind it, the device's copy of
    /// VRAM is compared with the image.
    pub check: std::cell::Cell<bool>,
    check_back: std::cell::RefCell<Option<Buffer>>,
    pub gpu: Gpu,
}

/// `v` as bytes (little-endian, as the shader reads it).
fn words(v: &[u32]) -> &[u8] {
    // SAFETY: u32 has no padding, its alignment exceeds u8's, and the length is exact.
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) }
}

/// The span of VRAM (64-bit layout, `[start, end)`) the framebuffer write can touch,
/// from the write registers: the clipped rows, mapped through the 32-bit path when it is
/// used (each 32-bit-path word lands in its bank's half of an 8-byte pair, so a range in
/// one bank is a span twice as long). All of VRAM when it is not a simple span.
pub fn fb_span(regs: RegDump<'_>) -> (usize, usize) {
    let s = fb_bytes(regs);
    (s.start, s.end)
}

/// [`fb_span`] with which of its bytes the write can touch: all of them, or through the
/// 32-bit path its bank's words alone (the other bank's lie between them, and are often
/// the framebuffer the display reads meanwhile).
pub fn fb_bytes(regs: RegDump<'_>) -> Span {
    let t = crate::fbw::Target::from_regs(regs);
    let (y0, y1) = (t.y_clip.0 as usize, t.y_clip.1 as usize);
    let full = Span::all(0, VRAM_SIZE);
    // A row wider than the stride runs into the next row's bytes, which are in the span
    // already, and on the last row past them: the span ends where the last row does. (Soul
    // Calibur's 24-bit frames clip X at 0..=640 with a stride of 640 pixels: three bytes
    // over, and all of VRAM as the span had every TA write wait for the render.)
    let row_bytes = (t.x_clip.1 as usize + 1) * t.mode.bytes_per_pixel() as usize;
    let a = t.base as usize + y0 * t.stride as usize;
    let b = t.base as usize + y1 * t.stride as usize + row_bytes.max(t.stride as usize);
    if y1 < y0 || b > VRAM_SIZE {
        return full;
    }
    if t.path64 {
        return Span::all(a, b);
    }
    const BANK: usize = VRAM_SIZE / 2;
    if (a < BANK) != ((b - 1) < BANK) {
        return full;
    }
    let bank = (a >= BANK) as u8;
    let (a, b) = (a % BANK, (b - 1) % BANK + 1);
    Span::lane((a & !3) * 2, ((b + 3) & !3) * 2, bank)
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub polys: usize,
    /// List entries (polygon instances in tiles) over all regions.
    pub entries: usize,
    pub chains: usize,
    pub sequential: bool,
    /// What goes to the shader as doubles (prep.rs): shading planes, polygons' edges
    /// and list entries' depth origins.
    pub soft_planes: usize,
    pub soft_edges: usize,
    pub soft_depths: usize,
    /// List entries whose edges and depth isp_soft.comp computed.
    pub slots: usize,
    /// Chains the SOFT build rendered: prep marked them, or a sample left the fast
    /// build's integer bounds (all of them when the frame runs in sequence).
    pub soft_chains: usize,
    pub prep: Duration,
    /// Wall time from the first submission to the last fence.
    pub gpu: Duration,
    /// GPU time of the dispatches (timestamps).
    pub gpu_busy: Duration,
    /// Buffer creation and upload; readback and the CPU's regions.
    pub upload: Duration,
    pub readback: Duration,
}

enum Soft {
    Building(std::thread::JoinHandle<Result<(Kernel, Kernel)>>),
    Ready(Kernel, Kernel),
    Failed(String),
}

impl Renderer {
    /// The SOFT kernels, waiting for their build if it is still going.
    fn soft_kernels(&self) -> Result<std::cell::Ref<'_, Soft>> {
        let mut s = self.soft.borrow_mut();
        if matches!(*s, Soft::Building(_)) {
            let Soft::Building(h) = std::mem::replace(&mut *s, Soft::Failed(String::new())) else { unreachable!() };
            *s = match h.join() {
                Ok(Ok((soft, isp))) => Soft::Ready(soft, isp),
                Ok(Err(e)) => Soft::Failed(format!("{e:#}")),
                Err(_) => Soft::Failed("the build thread panicked".into()),
            };
        }
        drop(s);
        let s = self.soft.borrow();
        if let Soft::Failed(e) = &*s {
            anyhow::bail!("building render.comp's SOFT pipelines: {e}");
        }
        Ok(s)
    }

    /// Whether the SOFT kernels are built (never waiting for them).
    fn soft_ready(&self) -> bool {
        let building = matches!(&*self.soft.borrow(), Soft::Building(h) if !h.is_finished());
        !building && self.soft_kernels().is_ok()
    }

    /// Wait for the SOFT kernels' build (frames go to the GPU as one submission only
    /// once they are there).
    pub fn wait_soft(&self) -> Result<()> {
        self.soft_kernels().map(|_| ())
    }

    pub fn new() -> Result<Self> {
        let gpu = Gpu::new()?;
        // ACCUCAST_VK_SPV: another build of render.comp (experiments, e.g. with parts
        // switched off by its #ifdefs).
        let spv = match std::env::var("ACCUCAST_VK_SPV") {
            Ok(p) => std::fs::read(p)?,
            Err(_) => shaders::RENDER.to_vec(),
        };
        // ACCUCAST_VK_SIMD: require a subgroup size (8, 16 or 32) where the device allows.
        let simd = std::env::var("ACCUCAST_VK_SIMD").ok().and_then(|v| v.parse().ok());
        let kernel = gpu.kernel_sized(&spv, NBUF as u32, 12, simd)?;
        let b = gpu.kernel_builder();
        let build = std::thread::Builder::new()
            .name("pvr soft build".into())
            .spawn(move || Ok((b.build(shaders::RENDER_SOFT, NBUF as u32, 12, simd)?, b.build(shaders::ISP_SOFT, 2, 4, None)?)))?;
        Ok(Self {
            kernel,
            soft: std::cell::RefCell::new(Soft::Building(build)),
            kept: false.into(),
            vram: None.into(),
            slots: Default::default(),
            turn: 0.into(),
            busy: Default::default(),
            last: None.into(),
            lines_back: None.into(),
            begun: 0.into(),
            failed: None.into(),
            fenced: None.into(),
            one: (!std::env::var("ACCUCAST_RENDER_AHEAD").is_ok_and(|v| v == "0")).into(),
            check: std::env::var_os("ACCUCAST_RENDER_CHECK").is_some().into(),
            check_back: None.into(),
            gpu,
        })
    }

    /// Render into `vram` (8 MB, the 64-bit path's layout) with the PVR registers `regs`.
    pub fn render(&self, vram: &mut [u8], regs: RegDump<'_>) -> Result<Stats> {
        assert_eq!(vram.len(), VRAM_SIZE);
        let mut image = Vram::from_dump64(vram).expect("8 MB");
        let st = self.render_image(&mut image, regs, None)?;
        let (a, b) = fb_span(regs);
        vram[a..b].copy_from_slice(&image.as_bytes()[a..b]);
        Ok(st)
    }

    /// Render into `image` with the PVR registers `regs`: only [`fb_span`] of it changes.
    /// `changed`: `image` is the one the render before this left, but for these pages
    /// (`None`: any image). The device's copy of VRAM is that image too, so only those
    /// pages are sent.
    pub fn render_image(&self, image: &mut Vram, regs: RegDump<'_>, changed: Option<&Changed>) -> Result<Stats> {
        let t0 = Instant::now();
        let p: Prepared = prep::prepare(image, regs);
        self.render_prepared(image, regs, p, t0.elapsed(), changed)
    }

    /// An image copied while the render before this one was still on its way lacks that
    /// render's frame (its hole, [`Vram::set_hole`]): put it in, from what the render read
    /// back. The image is then all of VRAM as this render's `STARTRENDER` found it.
    pub fn fill_hole(&self, image: &mut Vram) -> Result<()> {
        let Some(hole) = image.hole() else { return Ok(()) };
        let last = self.last.get();
        anyhow::ensure!(last.map(|l| l.0) == Some(hole), "the image lacks {hole:?}, which is not the last render's frame ({last:?})");
        let slot = self.slots[last.unwrap().1].borrow();
        hole.copy(slot.back.as_ref().expect("a render has read back").bytes(), image.as_bytes_mut());
        image.set_hole(None);
        Ok(())
    }

    /// [`Renderer::render_image`] with its preparation (`prep::prepare` of the same image
    /// and registers, which took `prep_time`) done by the caller: what reads the image
    /// alone can run beside it.
    pub fn render_prepared(&self, image: &mut Vram, regs: RegDump<'_>, p: Prepared, prep_time: std::time::Duration, changed: Option<&Changed>) -> Result<Stats> {
        let Ok(f) = self.begin(image, regs, p, prep_time, changed, None)? else { unreachable!("a frame behind no other is begun") };
        self.end(f, image, regs)
    }

    /// The first half of [`Renderer::render_prepared`]: the frame's buffers are filled,
    /// and where all of its work can go to the GPU as one submission it does.
    /// [`Renderer::end`] is the other half.
    ///
    /// `ahead` is a frame begun and not ended, the one before this: this one is begun
    /// behind it (its work handed to the GPU to do next, while the CPU still waits for
    /// that frame) if both are one submission each; if not the preparation comes back,
    /// for a `begin` when that frame has ended. Then `image` is this frame's but for
    /// its hole, which is that frame's bytes and stays unread; `changed` (what was
    /// written, [`Vram::take_changes`]) is to have no page that reaches into the hole's
    /// stretch, since the device's copy has the frame there and the image does not.
    pub fn begin(&self, image: &Vram, regs: RegDump<'_>, p: Prepared, prep_time: Duration, changed: Option<&Changed>, ahead: Option<&Flight>) -> Result<Result<Flight, Prepared>> {
        let t_up = Instant::now();
        // (Run in sequence, a frame the fast build fails is drawn again from its start;
        // the Y scaler's lines are the CPU's to write.)
        let open = self.one.get() && !p.sequential && p.ys.is_none() && self.soft_ready();
        if let Some(a) = ahead {
            if !(open && a.sent.is_some()) {
                return Ok(Err(p));
            }
            anyhow::ensure!(image.hole().is_some_and(|h| changed.is_some_and(|c| crate::worker::clear_of(&h, c))), "pages of the hole would be sent");
        } else {
            anyhow::ensure!(image.hole().is_none(), "the image has a hole");
            anyhow::ensure!(self.busy.iter().all(|b| !b.get()), "a frame is still on its way");
            self.last.set(None);
        }
        // (The device's copy is the last image only once a render has run to its end:
        // as it will have, when this one's work is behind that one's.)
        let kept = ahead.is_some() || self.kept.replace(false);
        let slot_n = self.turn.get();
        anyhow::ensure!(!self.busy[slot_n].get(), "both sets of buffers are in use");
        self.turn.set((slot_n + 1) % SETS);
        let id = self.begun.get() + 1;
        self.begun.set(id);
        let g = &self.gpu;
        // (Its hole is not looked at: no page sent reaches into it.)
        let vram = image.bytes_but_late();
        let mut slot = self.slots[slot_n].borrow_mut();
        let slot = &mut *slot;
        slot.bufs.resize_with(NBUF, || None);
        let mut dev = self.vram.borrow_mut();
        // VRAM: the pages the device's copy lacks, or all of it.
        let mut staged = Vec::new();
        let new = dev.is_none();
        if new {
            *dev = Some(g.buffer(VRAM_SIZE)?);
        }
        match (changed, kept && !new) {
            (Some(c), true) if ahead.is_some() => {
                // (The frame ahead reads the device's copy: the pages go there behind it.)
                let need: usize = spans(c).map(|(from, to)| to - from).sum();
                if slot.stage.as_ref().is_none_or(|b| b.size < need) {
                    slot.stage = Some(g.buffer(need.next_power_of_two())?);
                }
                let stage = slot.stage.as_mut().unwrap();
                let mut at = 0;
                for (from, to) in spans(c) {
                    stage.write(at, &vram[from..to]);
                    staged.push((at, from, to - from));
                    at += to - from;
                }
            }
            (Some(c), true) => {
                for (from, to) in spans(c) {
                    dev.as_mut().unwrap().write(from, &vram[from..to]);
                }
            }
            _ => {
                anyhow::ensure!(ahead.is_none(), "the device's copy of VRAM is not the frame ahead's");
                dev.as_mut().unwrap().write(0, vram);
            }
        }
        let data: [&[u8]; NBUF] = [&[], words(&p.frame), &p.polys, &p.shades, words(&p.regions), words(&p.chains), words(&p.lists), &[], &p.zdat, &[], &[]];
        let n = (p.chains.len() / prep::CHAIN_WORDS) as u32;
        let sizes = [0, 0, 0, 0, 0, 0, 0, p.scratch_words.max(1) * 4, 0, n as usize * 4, p.slots * prep::SOFT_ISP_OUT_WORDS * 4];
        for (i, d) in data.iter().enumerate().skip(1) {
            let need = d.len().max(sizes[i]).max(4);
            if slot.bufs[i].as_ref().is_none_or(|b| b.size < need) {
                slot.bufs[i] = Some(g.buffer(need.next_power_of_two())?);
            }
            let b = slot.bufs[i].as_mut().unwrap();
            match i {
                9 => b.bytes_mut()[..sizes[9]].fill(0),
                // Written by isp_soft.comp.
                10 => {}
                _ => b.write(0, d),
            }
        }
        if p.slots > 0 {
            if slot.isp_in.as_ref().is_none_or(|b| b.size < p.soft_isp.len()) {
                slot.isp_in = Some(g.buffer(p.soft_isp.len().next_power_of_two())?);
            }
            slot.isp_in.as_mut().unwrap().write(0, &p.soft_isp);
        }
        g.bind(&self.kernel, slot_n, &Self::bound(dev.as_ref().unwrap(), slot));
        let mut sent = None;
        if open {
            // All of it at once: the pages, the fast build's pass, the SOFT build's over
            // the chains that one flagged (it leaves at once in the others), and the
            // framebuffer's span copied to where the CPU reads it (cached system memory:
            // the GPU-side buffer is uncached for the CPU).
            let soft = self.soft_kernels()?;
            let Soft::Ready(soft_k, isp_k) = &*soft else { unreachable!() };
            if slot.back.is_none() {
                slot.back = Some(g.readback(VRAM_SIZE)?);
            }
            let dev = dev.as_ref().unwrap();
            let mut b = g.batch()?;
            if let Some(stage) = &slot.stage {
                b.copy(stage, dev, &staged);
            }
            let ds = self.dispatches(&p);
            b.run(&self.kernel, slot_n, &ds);
            if p.slots > 0 {
                g.bind(isp_k, slot_n, &[slot.isp_in.as_ref().unwrap(), slot.bufs[10].as_ref().unwrap()]);
                let pc = (p.frame[0] != 0) as u32; // the frame block's pixel-centre flag
                b.run(isp_k, slot_n, &[(pc.to_le_bytes().to_vec(), [p.slots as u32, 1, 1])]);
            }
            g.bind(soft_k, slot_n, &Self::bound(dev, slot));
            b.run(soft_k, slot_n, &ds);
            let (from, to) = fb_span(regs);
            b.copy(dev, slot.back.as_ref().unwrap(), &[(from, from, to - from)]);
            sent = Some((b.submit()?, Instant::now()));
        }
        self.busy[slot_n].set(true);
        Ok(Ok(Flight { id, slot: slot_n, p, behind: ahead.map(|a| a.id), sent, prep_time, upload: t_up.elapsed() }))
    }

    /// The shader's buffers in the order of its bindings.
    fn bound<'a>(vram: &'a Buffer, slot: &'a Slot) -> Vec<&'a Buffer> {
        std::iter::once(vram).chain(slot.bufs[1..].iter().map(|b| b.as_ref().unwrap())).collect()
    }

    /// A frame's chains as dispatches, where they run side by side: batches of them.
    fn dispatches(&self, p: &Prepared) -> Vec<(Vec<u8>, [u32; 3])> {
        let n = (p.chains.len() / prep::CHAIN_WORDS) as u32;
        let parts = tile_parts();
        let batch = std::env::var("ACCUCAST_VK_BATCH").ok().and_then(|v| v.parse().ok()).unwrap_or(BATCH);
        let mut ds = Vec::new();
        let mut base = 0;
        while base < n {
            let count = batch.min(n - base);
            ds.push((push(base, count, 0), [count * parts, 1, 1]));
            base += count;
        }
        ds
    }

    /// Whether the GPU has done `f`'s work, waiting up to `timeout` for it (at once,
    /// when its work is all [`Renderer::end`]'s to have done).
    pub fn wait(&self, f: &Flight, timeout: Duration) -> Result<bool> {
        match &f.sent {
            Some((sent, _)) => self.gpu.wait(sent, timeout),
            None => Ok(true),
        }
    }

    /// The second half of [`Renderer::render_prepared`], after [`Renderer::begin`]: the
    /// frame is in `image` (the one it was begun with, whole) when this returns.
    pub fn end(&self, f: Flight, image: &mut Vram, regs: RegDump<'_>) -> Result<Stats> {
        let (id, slot_n) = (f.id, f.slot);
        let r = self.ended(f, image, regs);
        self.busy[slot_n].set(false);
        match &r {
            Ok(_) => {
                // (With a frame begun behind this one, the device's copy is on its way
                // to being that one's.)
                self.kept.set(self.begun.get() == id);
                self.last.set(Some((fb_bytes(regs), slot_n)));
            }
            Err(_) => self.failed.set(Some(id)),
        }
        r
    }

    fn ended(&self, f: Flight, image: &mut Vram, regs: RegDump<'_>) -> Result<Stats> {
        let Flight { id: f_id, slot: slot_n, p, behind, sent, prep_time, upload } = f;
        let g = &self.gpu;
        let n = (p.chains.len() / prep::CHAIN_WORDS) as u32;
        let mut gpu_ns = 0.0;
        let mut soft_chains = 0;
        let gpu_time;
        let t_back;
        let (a, b) = fb_span(regs);
        let mut slot = self.slots[slot_n].borrow_mut();
        let slot = &mut *slot;
        let failed = |slot: &Slot| slot.bufs[9].as_ref().unwrap().bytes()[..n as usize * 4].chunks(4).filter(|w| *w != [0; 4]).count();
        if let Some((sent, at)) = sent {
            gpu_ns += g.finish(sent)?;
            let now = Instant::now();
            // (Behind another frame's, its work began when that one's ended.)
            gpu_time = now - self.fenced.get().map_or(at, |e| e.max(at));
            self.fenced.set(Some(now));
            t_back = now;
            anyhow::ensure!(behind.is_none() || behind != self.failed.get(), "the frame before failed");
            anyhow::ensure!(image.hole().is_none(), "the image has a hole");
            soft_chains = failed(slot);
            image.as_bytes_mut()[a..b].copy_from_slice(&slot.back.as_ref().unwrap().bytes()[a..b]);
        } else {
            anyhow::ensure!(image.hole().is_none(), "the image has a hole");
            let vram = image.as_bytes_mut();
            let mut dev = self.vram.borrow_mut();
            let dev = dev.as_mut().unwrap();
            let t1 = Instant::now();
            let parts = tile_parts();
            let run = |k: &Kernel, dev: &Buffer, slot: &Slot, gpu_ns: &mut f64| -> Result<()> {
                g.bind(k, slot_n, &Self::bound(dev, slot));
                let ds = if p.sequential { vec![(push(0, n, 1), [parts, 1, 1])] } else { self.dispatches(&p) };
                // Batches of chains, as dispatches in submissions of `per_submit` each.
                let per_submit = std::env::var("ACCUCAST_VK_SUBMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
                for chunk in ds.chunks(per_submit.max(1)) {
                    let mut b = g.batch()?;
                    b.run(k, slot_n, chunk);
                    *gpu_ns += g.finish(b.submit()?)?;
                }
                Ok(())
            };
            // In sequence a tile's state carries from chain to chain, so a frame with any
            // marked chain goes to the SOFT build whole, without the fast pass.
            let marked = p.chains.chunks(prep::CHAIN_WORDS).any(|c| c[3] != 0);
            let mut fast = false;
            if !(p.sequential && marked) {
                run(&self.kernel, dev, slot, &mut gpu_ns)?;
                fast = true;
            }
            let failed = failed(slot);
            if !fast || failed > 0 {
                if p.sequential {
                    if fast {
                        // Again from the frame's start.
                        dev.write(0, vram);
                    }
                    soft_chains = n as usize;
                } else {
                    soft_chains = failed;
                }
                let soft = self.soft_kernels()?;
                let Soft::Ready(soft_k, isp_k) = &*soft else { unreachable!() };
                if p.slots > 0 {
                    let pc = (p.frame[0] != 0) as u32; // the frame block's pixel-centre flag
                    g.run(isp_k, &[slot.isp_in.as_ref().unwrap(), slot.bufs[10].as_ref().unwrap()], &pc.to_le_bytes(), [p.slots as u32, 1, 1])?;
                    gpu_ns += g.last_gpu_ns.get();
                }
                run(soft_k, dev, slot, &mut gpu_ns)?;
            }
            gpu_time = t1.elapsed();
            self.fenced.set(Some(Instant::now()));
            t_back = Instant::now();
            // Read back the framebuffer's span through cached system memory (the GPU-side
            // buffer is uncached for the CPU).
            if slot.back.is_none() {
                slot.back = Some(g.readback(VRAM_SIZE)?);
            }
            let back = slot.back.as_ref().unwrap();
            if let Some((at, w, h)) = p.ys {
                // The Y scaler: the shader left the lines in scratch (fbw::YScale).
                let n = w * h * 4;
                let mut lb = self.lines_back.borrow_mut();
                if lb.as_ref().is_none_or(|l| l.size < n) {
                    *lb = Some(g.readback(n.next_power_of_two())?);
                }
                let lb = lb.as_ref().unwrap();
                g.copy_to(slot.bufs[7].as_ref().unwrap(), lb, at * 4, 0, n)?;
                let lines: Vec<u32> = lb.bytes()[..n].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                let t = crate::fbw::Target::from_regs(regs);
                t.write_scaled(&crate::fbw::YScale::from_regs(regs), vram, &lines, w, h);
                // The device's copy of VRAM, as the next frame expects it; and the frame
                // where a read back one would be.
                dev.write(a, &vram[a..b]);
                g.copy_range(dev, back, a, b - a)?;
            } else {
                g.copy_range(dev, back, a, b - a)?;
                vram[a..b].copy_from_slice(&back.bytes()[a..b]);
            }
        }
        let stats = Stats {
            polys: p.polys.len() / prep::POLY_BYTES,
            entries: p.lists.len(),
            chains: n as usize,
            sequential: p.sequential,
            soft_planes: p.soft_planes,
            soft_edges: p.soft_edges,
            soft_depths: p.soft_depths,
            slots: p.slots,
            soft_chains,
            prep: prep_time,
            gpu: gpu_time,
            gpu_busy: Duration::from_nanos(gpu_ns as u64),
            upload,
            readback: t_back.elapsed(),
        };
        // ACCUCAST_RENDER_CHECK: the device's copy of VRAM is the image, every byte (what
        // sending only the pages written since the frame before relies on). Not with a
        // frame behind this one, whose pages are on their way into it.
        if self.check.get() && self.begun.get() == f_id {
            let mut all = self.check_back.borrow_mut();
            if all.is_none() {
                *all = Some(g.readback(VRAM_SIZE)?);
            }
            let all = all.as_ref().unwrap();
            g.copy(self.vram.borrow().as_ref().unwrap(), all, VRAM_SIZE)?;
            let (dev, image) = (&all.bytes()[..VRAM_SIZE], image.as_bytes());
            if let Some(at) = dev.iter().zip(image).position(|(d, i)| d != i) {
                anyhow::bail!("the device's copy of VRAM differs from the image at {at:#x} (frame {f_id}, drawing to {:x?})", fb_bytes(regs));
            }
        }
        // The frame's buffers, for the next one to fill.
        prep::recycle(p);
        Ok(stats)
    }
}

/// render.comp's push constants: the first chain, how many, and whether in sequence.
fn push(base: u32, count: u32, seq: u32) -> Vec<u8> {
    [base, count, seq].iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // A build still going uses the device, which goes after this.
        if let Soft::Building(h) = std::mem::replace(self.soft.get_mut(), Soft::Failed(String::new())) {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod span_tests {
    use super::*;
    use accucast_core::pvr_regs as r;

    /// The write registers for a frame at `sof1` (32-bit path unless bit 24), `stride`
    /// bytes a row, pack mode `mode`, X clipped to `0..=x1` and Y to `0..=y1`.
    fn regs(sof1: u32, stride: u32, mode: u32, x1: u32, y1: u32) -> Vec<u8> {
        let mut d = vec![0u8; r::PVR_REG_DUMP_SIZE];
        let mut put = |o: u32, v: u32| d[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
        put(r::FB_W_SOF1, sof1);
        put(r::FB_W_LINESTRIDE, stride / 8);
        put(r::FB_W_CTRL, mode);
        put(r::FB_X_CLIP, x1 << 16);
        put(r::FB_Y_CLIP, y1 << 16);
        d
    }

    #[test]
    fn a_row_one_pixel_over_the_stride_ends_the_span_there() {
        // 24-bit, 640 pixels a row, X clipped at 0..=640 (Soul Calibur): the last row's
        // extra pixel is three bytes past the rows, not a reason for all of VRAM.
        let d = regs(0x0100_0000 | 0x60_0000, 1920, 4, 640, 479);
        assert_eq!(fb_span(RegDump(&d)), (0x60_0000, 0x60_0000 + 479 * 1920 + 641 * 3));
        // Within the stride, the rows as before.
        let d = regs(0x0100_0000 | 0x20_0000, 1280, 1, 639, 479);
        assert_eq!(fb_span(RegDump(&d)), (0x20_0000, 0x20_0000 + 480 * 1280));
    }
}
