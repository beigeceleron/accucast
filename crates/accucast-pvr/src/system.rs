//! The console's PVR as the SH-4 sees it: [`System`] wraps the physical memory
//! map ([`Dreamcast`]) and gives the PVR register block and the Tile
//! Accelerator FIFO their behaviour, so a CPU core running behind
//! `CacheBus<System>` can send a display list and get a rendered frame.
//!
//! - Words written to the TA polygon FIFO (`0x1000_0000`, directly or through a
//!   Store Queue flush) are assembled into parameters and fed to [`Ta`],
//!   which writes the parameter records and object lists into VRAM.
//! - Writing bit 31 of `TA_LIST_INIT` configures the TA from the `TA_*`
//!   registers and lays out the object list blocks. `TA_ISP_CURRENT` (a byte
//!   address) and `TA_NEXT_OPB` (a word address, as on the console) read back
//!   the TA's progress. `ISTERR` bit 3 is raised when `TA_OL_LIMIT` comes
//!   within a block of `TA_NEXT_OPB` (at a list init, a limit write or as the
//!   list grows; [`Ta`]).
//! - An End Of List parameter raises the matching `ISTNRM` bit.
//! - Writing `STARTRENDER` renders on the GPU ([`Renderer`](crate::render::Renderer))
//!   into VRAM and raises the three render-done bits. A machine needs a Vulkan device
//!   that meets the renderer's baseline: [`System::new`] fails without one.
//!
//! The TA takes time as the console's does ([`TaClock`], `hil/tests/ta_dma_time`): it
//! works through its FIFO a parameter at a time, a store queue's burst or a DMA's line
//! waits for room in the FIFO, and an End Of List's interrupt comes when the TA is done
//! with it. Parameters are stored when the front end takes them; an object's tile
//! entries as the binner reaches each tile (`crate::ta::Job`, `hil/tests/ta_clip_time`),
//! so a user clip sent while it bins reaches the tiles it has not. Renders take the time
//! `crate::timing` gives (the host takes its own: the render runs on a thread and its
//! framebuffer lands when the console next looks, [`Worker`]).

use crate::worker::Worker;
use crate::ta::{Ta, TaConfig};
use accucast_core::holly::nrm;
use accucast_core::memmap::Dreamcast;
use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::sh4::cache::PhysMem;

const PVR_BASE: u32 = 0x005F_8000;
const PVR_END: u32 = 0x005F_A000;
/// Offset of the PVR registers inside `Dreamcast::holly`.
const HOLLY_PVR: usize = (PVR_BASE - 0x005F_6000) as usize;

fn in_ta_fifo(a: u32) -> bool {
    matches!(a, 0x1000_0000..=0x107F_FFFF | 0x1200_0000..=0x127F_FFFF)
}

fn in_yuv_fifo(a: u32) -> bool {
    matches!(a, 0x1080_0000..=0x10FF_FFFF | 0x1280_0000..=0x12FF_FFFF)
}

/// `ISTNRM` bit raised when each list type's End Of List arrives.
const LIST_DONE_BIT: [u32; 5] = [
    nrm::TA_OPAQUE_LIST_DONE,
    nrm::TA_OPAQUE_MODVOL_DONE,
    nrm::TA_TRANS_LIST_DONE,
    nrm::TA_TRANS_MODVOL_DONE,
    nrm::TA_PUNCH_THROUGH_DONE,
];

/// The TA's time, in CPU cycles, as `hil/tests/ta_dma_time` measured it: a parameter
/// costs the front end `VERTEX` (or `PARAM` for a header or other control parameter); the
/// tiles an object is registered in are the binner's, which works beside the front end
/// (`crate::ta`, `hil/tests/ta_clip_time`); an End Of List waits for the binner and costs
/// `END` and `END_TILE` for each tile of the
/// tile area. The FIFO holds `FIFO` lines the TA has not yet taken.
#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct TaClock {
    /// The cycle the TA takes each line still in the FIFO (or taken lately), oldest first.
    taken: std::collections::VecDeque<u64>,
    /// The cycle the TA is done with all it has been given.
    free: u64,
    /// End-of-list bits due, by cycle.
    due: std::collections::VecDeque<(u64, u32)>,
}

impl TaClock {
    /// Lines; with the three a polygon's front end takes while the binner is busy, the 12
    /// that `ta_dma_time` first fitted with the two working one after the other.
    const FIFO: usize = 8;
    const VERTEX: u64 = 16;
    /// A polygon's vertex: untextured 32-byte, textured 32-byte, and 64-byte (textured
    /// float colour or two volumes). `hil/tests/ta_strip_cost`: strips of one part take
    /// 14.0 cycles an untextured vertex from 5 vertices up, 18 a textured one and 24.5 a
    /// 64-byte one (shorter strips go by their records' writes, `ta::PART_WRITE`);
    /// `hil/tests/ta_ol_addr`: 57 a strip of four untextured vertices where its tiles'
    /// entries cost nothing. (The 16 a line the probes before those fitted had the
    /// entries' writes in it.) Sprites' and modifier volumes' 64 bytes take two lines'
    /// `VERTEX`. `VERTEX_TEX` stays 20: with 18 or 19 the frames of three games
    /// (`hil/tests/ta_game_replay`), 1-6% quick as it is, are 1-3% quicker.
    const VERTEX_POLY: u64 = 14;
    const VERTEX_TEX: u64 = 20;
    const VERTEX_64: u64 = 25;
    const PARAM: u64 = 16;
    /// An End Of List's start, before its tiles: it goes on while the binner finishes a
    /// strip, but not an array object. One one-tile-high quad's list ends when a one-tile
    /// quad's does (`ta_list_time`, `ta_dma_time`, 32- or 64-byte vertices), a full-screen
    /// quad's 100 cycles sooner than a model that waited; a sprite's or a modifier volume
    /// triangle's in a row 96 cycles later than in one tile.
    const END: u64 = 100;
    /// 3.2 a tile, in 1/20s, the display's bursts aside (`hil/tests/ta_strip_phase`: an
    /// empty list's End Of List, 1x1 tiles 180 cycles and 20 x 15 1,142, between bursts).
    const END_TILE_20: u64 = 64;

    /// The first cycle from `at` a line can go into the FIFO.
    fn ready(&mut self, at: u64) -> u64 {
        while self.taken.front().is_some_and(|&t| t <= at) {
            self.taken.pop_front();
        }
        if self.taken.len() < Self::FIFO {
            at
        } else {
            self.taken[self.taken.len() - Self::FIFO]
        }
    }

    /// A line arrives at `t`: when the TA takes it.
    fn arrive(&mut self, t: u64) -> u64 {
        let take = t.max(self.free);
        self.taken.push_back(take);
        self.free = take;
        take
    }

    /// The cycle the TA is done with all it has been given, and its interrupts are up.
    pub fn done_at(&self) -> u64 {
        self.free
    }

    /// The last `lines` lines are taken at `t` at the earliest.
    fn delay_last(&mut self, lines: usize, t: u64) {
        for x in self.taken.iter_mut().rev().take(lines) {
            *x = (*x).max(t);
        }
    }

    /// The TA spends `c` cycles on what the last line completed.
    fn spend(&mut self, c: u64) {
        self.free += c;
    }
}

/// The lines of each field the display reads the framebuffer on: the first of each
/// (`VO_STARTY`), and how many (`FB_R_SIZE`'s, twice each with line doubling).
fn picture_lines(regs: &RegDump) -> ([u64; 2], u64) {
    let (starty, fb_r_ctrl) = (regs.get(r::VO_STARTY), regs.get(r::FB_R_CTRL));
    let lines = (((regs.get(r::FB_R_SIZE) >> 10) & 0x3FF) as u64 + 1) << (fb_r_ctrl >> 1 & 1);
    ([(starty & 0x3FF) as u64, (starty >> 16 & 0x3FF) as u64], lines)
}

/// How far ahead [`update_reads`] works out the display's fetch bursts (cycles: two
/// frames and more), and how far back it keeps them.
const READS_AHEAD: u64 = 8_000_000;
const READS_BEHIND: u64 = 1_000_000;

/// Bring the TA's [`Ta::bursts`] up to date: when the display fetches on the picture's
/// lines, from a little before now to [`READS_AHEAD`] on; worked out again when the
/// registers they follow have changed at a list init, and carried on from where they end
/// when now is half way there (`drain_fifo` calls it then).
fn update_reads(dc: &Dreamcast, ta: &mut Ta) {
    ta.reads_check = false;
    let regs = RegDump(&dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]);
    let mut key = [r::FB_R_CTRL, r::VO_STARTY, r::FB_R_SIZE, r::SPG_LOAD, r::SPG_CONTROL].map(|a| regs.get(a));
    // The display's fetches hold the TA's writes only where the framebuffer it shows is in
    // the SDRAM chip pair the TA writes (bit 22 of an address on the 32-bit path): the
    // other pair's is as the display off (`hil/tests/ta_game_replay`: Dead or Alive 2's
    // lists at 0 lose 6-8% showing the framebuffer at 0x17A000 and nothing showing
    // 0x57A000's; Crazy Taxi's and Jet Grind Radio's at 0x400000, showing 0x200000's,
    // nothing).
    if (regs.get(r::FB_R_SOF1) ^ ta.cfg.isp_base) >> 22 & 1 != 0 {
        key[0] &= !1;
    }
    let now = dc.now();
    let fresh = ta.reads_key.0 != key;
    if !fresh && now + READS_AHEAD / 2 < ta.reads_key.1 {
        return;
    }
    let keep = now.saturating_sub(READS_BEHIND);
    let (lo, end) = (if fresh { keep } else { ta.reads_key.1 }, now + READS_AHEAD);
    if fresh {
        ta.bursts.clear();
    } else {
        // (What is past: the bursts before `keep`.)
        let i = ta.bursts.partition_point(|&b| b < keep);
        ta.bursts.drain(..i);
    }
    if key[0] & 1 == 0 {
        ta.reads_key = (key, u64::MAX);
        return;
    }
    let (first, lines) = picture_lines(&regs);
    // The display's fetch bursts on the picture's lines (`crate::ta::BURST_EVERY`): a
    // grid from each field's start, kept between `BURST_FROM` and `BURST_TO` of a line.
    let lc = dc.spg.line_cycles();
    let scale = lc / crate::timing::VGA_LINE;
    let (every, from, to, phase) = (crate::ta::BURST_EVERY * scale, crate::ta::BURST_FROM * scale, crate::ta::BURST_TO * scale, crate::ta::BURST_PHASE * scale);
    let bursts = &mut ta.bursts;
    let (lo_t, hi_t) = (lo as f64, end as f64);
    dc.spg.field_starts(lo, end, |second, field, next| {
        let k0 = first[second as usize] as f64;
        let grid = field + phase;
        // The first of the field's picture lines that ends after `lo`.
        let mut k = ((lo_t - to - field) / lc - k0).floor().max(0.0);
        while k < lines as f64 {
            let start = field + (k0 + k) * lc;
            if start >= hi_t || start >= next {
                break;
            }
            let (a, z) = ((start + from).max(lo_t), (start + to).min(hi_t));
            let mut b = grid + ((a - grid) / every).ceil() * every;
            while b < z {
                bursts.push(b.round() as u64);
                b += every;
            }
            k += 1.0;
        }
    });
    ta.reads_key = (key, end);
}

/// Sort-DMA's registers (manual §2.6.5.3, §8.4.1).
const SB_SDSTAW: u32 = 0x005F_6810;
const SB_SDBAAW: u32 = 0x005F_6814;
const SB_SDWLT: u32 = 0x005F_6818;
const SB_SDLAS: u32 = 0x005F_681C;
const SB_SDST: u32 = 0x005F_6820;
const SB_SDDIV: u32 = 0x005F_6860;
/// `ISTNRM` bit 20: Sort-DMA's end; `ISTERR` bit 28: its parameter error (not `ISTNRM`'s,
/// as §2.6.5.3 has it: `hil/tests/ta_features`, `sd_param_error`).
const SORT_DMA_END: u32 = 20;
const SORT_DMA_ERROR: u32 = 28;
/// Sort-DMA's times (cycles), as two clocks: its reads from RAM (fetch) run ahead of the
/// lines' arrival at the TA (delivery). Fetch: from the `SB_SDST` write to a table read's
/// start, the read (a 32-bit or 16-bit entry), finding a polygon's global parameter, each
/// 32-byte line. Delivery: a line reaches the TA's FIFO `SD_LAT` after its fetch and
/// `SD_LINE` after the line before at the soonest (later if the FIFO is full: [`TaClock`]).
/// Ends: `SD_END` after the last line's delivery (or after an End Of DMA code's read when
/// no line went), at the last delivery when stopped or on the parameter error, `SD_STOP`
/// after the table read a stop cancelled. Fitted to `ta_features`' `sd_*` on the console
/// (four runs within 32 cycles; times to a poll of `ISTNRM` or `SB_SDST`, about 40 cycles
/// on): no polygon 185-189, one 423-459, 8 linked 1,337-1,369, 64 8,679-8,741 (132 a
/// polygon of four lines, the delivery's pace; the TA alone would take about 67); three by
/// three table entries 693-779 (32-bit) and 793-819 (16-bit); the parameter error 341-345;
/// stopped after 0 to 80 reads of `SB_SDST` (20.1 cycles each) 160 to 2,366 with no table
/// entry read after 0 and 2, then 1, 2, 4, 8 and 16 polygons sent: the fetch's 100 a polygon
/// decides how many go. The model: 182, 458, 1,378, 8,784; 737 and 872; 345; 164 to 2,299,
/// with the same entries read and polygons sent.
const SD_START: u64 = 24;
const SD_TABLE: u64 = 46;
const SD_TABLE16: u64 = 84;
const SD_LINK: u64 = 20;
const SD_FETCH: u64 = 20;
const SD_LAT: u64 = 77;
const SD_LINE: u64 = 33;
const SD_END: u64 = 76;
const SD_STOP: u64 = 60;
/// A link that is no link: the parameter error's last lines.
const SD_ERROR: u32 = u32::MAX;

/// What Sort-DMA does next ([`SortDma`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
enum SdStep {
    /// Read the start link table's next entry.
    Table,
    /// Find the global parameter of the polygon at this address (in its first 128 bytes).
    Link(u32),
    /// Send `left` lines from `at` to the TA, then go by `next` (a link, 1 the End Of List
    /// code, 2 the End Of DMA code, [`SD_ERROR`]).
    Lines { at: u32, left: u32, next: u32 },
    /// Done: its registers and its interrupt (`error`: the parameter error's).
    End { error: bool },
}

/// Sort-DMA under way: the TA's polygons read from RAM by a table of start links and
/// the links in their global parameters' words 6 and 7 (the size in lines, 0 for 256, and
/// the next link), each sent to the TA's polygon FIFO a line at a time
/// (`hil/tests/ta_features`, `sd_*`: as the manual's §2.6.5.3 has it). At its end
/// `SB_SDST` reads 0, `SB_SDDIV` holds the table entries read and `SB_SDSTAW` the table's
/// 32-byte line after the last entry read (`sd_basic`, `sd_empty`: moved on 32 bytes after
/// one entry and after three). `SB_SDST` = 0 stops it: no table read or polygon whose fetch
/// had not begun goes, what was fetched is delivered, and no interrupt (`sd_stop_*`); it
/// reads 1 until then. Times: [`SD_START`].
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct SortDma {
    /// The cycle of its next step: a table read's or a polygon's fetch beginning, a line's
    /// delivery, the end.
    at: u64,
    step: SdStep,
    /// The fetch clock, and the delivery's: when the last line went (0: none yet).
    fetch: u64,
    delivered: u64,
    /// The start link table's next entry, and the last read.
    table: u32,
    last: u32,
    reads: u32,
    /// When `SB_SDST` = 0 was written.
    stop_at: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct System {
    pub dc: Dreamcast,
    pub ta: Option<Ta>,
    pub ta_clock: TaClock,
    /// The cycle the access just asked about starts ([`PhysMem::bus_start`]).
    bus_s: Option<u64>,
    /// Words the FIFO has received (those that do not yet make a whole parameter wait in
    /// `dc.ta_poly`).
    pub ta_words: u64,
    /// `STARTRENDER`s executed.
    pub renders: u32,
    /// The console's cycles from each render's STARTRENDER to its end (the TSP done), and
    /// the tiles rendered, summed over the renders resolved: for a view of the console's
    /// own load (not kept in a save state, and nothing reads them back).
    #[serde(skip)]
    pub render_cycles: u64,
    #[serde(skip)]
    pub render_tiles: u64,
    /// Whether the display read the framebuffer at the last STARTRENDER (`dump_frame`).
    last_display: bool,
    #[serde(skip, default = "Worker::none")]
    renderer: Worker,
    /// The render in progress whose done time is not known yet: counted on the render
    /// thread, taken when the console reaches `check` (the earliest the render could
    /// raise a bit), which `next_event` includes. u64::MAX: none.
    check: u64,
    counting: Option<Counting>,
    /// The TA's YUV converter ([`Yuv`]).
    pub yuv: Yuv,
    /// `ACCUCAST_TA_RECORD` ([`TaRecord`]): list inits so far, the stream being recorded,
    /// and whether the TA's lines come by CH2-DMA now ([`PhysMem::ch2_lines`]).
    #[serde(skip)]
    list_inits: u32,
    #[serde(skip)]
    ta_rec: Option<TaRecord>,
    #[serde(skip)]
    ch2: bool,
    /// The cycle the last line for the TA's FIFO was sent, before any wait for room.
    #[serde(skip)]
    ta_issue: u64,
    /// The TA's face colours ([`Ta::face`]) while it is reset (`SOFTRESET`): they outlive
    /// it, and list inits, on the console.
    #[serde(default)]
    ta_face: [[f32; 4]; 2],
    /// Sort-DMA under way.
    #[serde(default)]
    sd: Option<SortDma>,
}

/// `ACCUCAST_TA_RECORD=DIR:N,M,...`: the TA's input from list init N (counted from 1) to
/// the next, written to `DIR/ta_N.bin` for `hil/tests/ta_game_replay` to send on the console
/// at the game's pace. Little-endian u32s: `TARP`, 2, the SPG line of the list init and
/// the cycles into it, the entries' count, the PVR registers at the list init (0x2000
/// bytes from 0x005F8000), then 11 words an entry: the cycle from the list init it was
/// sent (a line by the CPU: before any wait for the FIFO to have room), the cycle it was
/// taken, its kind, 8 words. Kinds: 0 a line by the CPU (a store queue's burst), 1 a line by
/// CH2-DMA, 2 a word by the CPU (the first), 3 a CH2-DMA starting (its bytes, its lines
/// the kind-1 entries after it), 4 a TA register written (its offset, the value).
struct TaRecord {
    path: std::path::PathBuf,
    t0: u64,
    line: u32,
    into: u32,
    regs: Vec<u8>,
    entries: Vec<[u32; 11]>,
}

impl TaRecord {
    fn push(&mut self, sent: u64, taken: u64, kind: u32, w: &[u32]) {
        let mut e = [0u32; 11];
        let rel = |t: u64| t.saturating_sub(self.t0).min(u32::MAX as u64) as u32;
        (e[0], e[1], e[2]) = (rel(sent), rel(taken), kind);
        e[3..3 + w.len()].copy_from_slice(w);
        self.entries.push(e);
    }

    fn write(&self) {
        let mut b = Vec::with_capacity(20 + self.regs.len() + self.entries.len() * 44);
        for w in [u32::from_le_bytes(*b"TARP"), 2, self.line, self.into, self.entries.len() as u32] {
            b.extend(w.to_le_bytes());
        }
        b.extend(&self.regs);
        for e in &self.entries {
            for w in e {
                b.extend(w.to_le_bytes());
            }
        }
        let r = std::fs::write(&self.path, b);
        eprintln!("ta record: {} entries to {} ({:?})", self.entries.len(), self.path.display(), r.is_ok());
    }
}

/// The TA's YUV-data converter (arch.txt 3.8.1 and `TA_YUV_TEX_*`): macroblocks of YUV420
/// (U 8x8, V 8x8, Y0-Y3 8x8: 384 bytes) or YUV422 (U0 V0 Y0 Y1 U1 V1 Y2 Y3: 512 bytes)
/// arrive in the YUV FIFO and are written to texture memory (64-bit area) from
/// `TA_YUV_TEX_BASE` as YUV422 texels, non-twiddled: the left texel of a pair Y0<<8 | U,
/// the right Y1<<8 | V. With `YUV_Tex` 0 they make one texture of (U_Size+1)*16 by
/// (V_Size+1)*16, macroblocks left to right then down; with 1, (U_Size+1)*(V_Size+1)
/// 16x16 textures one after another. After the last macroblock `ISTNRM` bit 6 is raised
/// (after the time below) and the converter starts again at the base. `TA_YUV_TEX_CNT` (13 bits)
/// counts every macroblock stored, each when its output is done. Unlike the manual says, writing `TA_YUV_TEX_BASE`
/// restarts nothing: a part-received macroblock is kept, the position within the
/// texture goes on (only the address it counts from changes) and the count is not
/// cleared. A TA soft reset (`SOFTRESET` bit 0) clears all three; the ISP/TSP's (bit 1)
/// none. All measured with `hil/tests/yuv_suite` (`hil/hw/yuv_suite.txt`). Time: the
/// FIFO takes lines at the converter's pace ([`YUV_LINE`] and the rest); a block's texels
/// are written the moment its last bytes arrive, the interrupt comes when its time is up.
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct Yuv {
    /// Bytes of the macroblock being received.
    buf: Vec<u8>,
    /// The position within the texture, in macroblocks.
    done: u32,
    /// Macroblocks stored in all (`TA_YUV_TEX_CNT`, 13 bits).
    count: u32,
    /// The cycle the converter's engine is done with all it has been given.
    free: u64,
    /// When the engine is done with each line still in its input FIFO, oldest first.
    queued: std::collections::VecDeque<u64>,
    /// When each block not yet counted finishes its output, oldest first.
    counting: std::collections::VecDeque<u64>,
    /// The line just asked for is a DMA's first and found the engine idle: it pays the
    /// start-up (set when the bus is asked).
    #[serde(skip)]
    idle: bool,
    /// A CH2-DMA into the converter is running (its lines are written as it starts).
    #[serde(skip)]
    dma: bool,
}



/// The converter's time, fitted to `yuv_suite`'s timing cases through the emulator's own
/// run of it: CH2-DMAs and store-queue copies of 1, 8 and 64 YUV420 blocks and 64 YUV422
/// blocks (the console's runs of one case differ by up to 300 cycles). Lines go into a
/// FIFO of [`YUV_FIFO`] lines; the engine takes each in [`YUV_LINE`] cycles, then holds
/// for [`YUV_BLOCK`] writing a finished block out while the FIFO goes on filling; a DMA
/// starts [`YUV_START`] late; the end interrupt comes [`YUV_IRQ`] after the last block's
/// output. So slow input (the store queues, about 28 a line) hides the output, and fast
/// input (CH2-DMA) waits for the engine. Every case within 2.4%: 64 blocks by DMA 24,049
/// cycles to the DMA's end (console 24,557), the interrupt 204 after it (204); by store
/// queue 22,610 (22,553), +49 (+46); YUV422 by DMA 28,089 (27,780), by store queue
/// 30,580 (30,898); one block 1,482 (1,510) and 1,298 (1,272); eight 4,054 (3,858) and
/// 3,166 (3,195).
const YUV_LINE: u64 = 10;
const YUV_BLOCK: u64 = 173;
const YUV_FIFO: usize = 5;
const YUV_START: u64 = 355;
const YUV_IRQ: u64 = 18;
/// More per block's output while a render runs (it shares texture memory): fitted to
/// `yuv_render`, a 64-block DMA beside a render of 8 textured translucent full-screen
/// layers, 4,660 cycles later than alone on the console (here 4,490). Only a render
/// already running when a block's output starts counts: a CH2-DMA's lines are all timed
/// as it starts, so a render started during the DMA does not slow it here (on the
/// console it does as much).
const YUV_BLOCK_RENDER: u64 = 73;

/// `ISTNRM` bit of the YUV converter's end (TAYUVINT).
const YUV_DONE_BIT: u32 = 6;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(from = "CountingState", into = "CountingState")]
struct Counting {
    start: u64,
    display: bool,
    counted: std::sync::Arc<crate::worker::Counted>,
}

/// A [`Counting`] in a save state: the count itself, which the render thread has made
/// by then ([`System::save_state`] waits for it).
#[derive(serde::Serialize, serde::Deserialize)]
struct CountingState {
    start: u64,
    display: bool,
    work: crate::timing::Work,
}

impl From<CountingState> for Counting {
    fn from(c: CountingState) -> Self {
        Counting { start: c.start, display: c.display, counted: std::sync::Arc::new(crate::worker::Counted::ready(c.work)) }
    }
}

impl From<Counting> for CountingState {
    fn from(c: Counting) -> Self {
        CountingState { start: c.start, display: c.display, work: c.counted.peek() }
    }
}

impl System {
    /// The console at power-on, with the GPU it renders on: an error if there is no
    /// Vulkan device the renderer can use (`accucast vk-probe` lists them).
    pub fn new() -> anyhow::Result<Self> {
        let renderer = Worker::new().map_err(|e| anyhow::anyhow!("the PVR renders through Vulkan, and no usable device was found: {e:#}"))?;
        let mut s = Self { dc: Dreamcast::new(), ta: None, ta_clock: TaClock::default(), bus_s: None, ta_words: 0, renders: 0, render_cycles: 0, render_tiles: 0, renderer, check: u64::MAX, counting: None, last_display: true, yuv: Yuv::default(), list_inits: 0, ta_rec: None, ch2: false, ta_issue: 0, ta_face: [[0.0; 4]; 2], sd: None };
        s.set_reg(r::ID, r::HOLLY_PVR_ID);
        s.set_reg(r::REVISION, 0x11);
        Ok(s)
    }

    /// Host time spent on renders, for measuring the emulator.
    pub fn render_time(&self) -> crate::worker::Time {
        self.renderer.time()
    }

    pub fn reg(&self, off: u32) -> u32 {
        let o = HOLLY_PVR + off as usize;
        u32::from_le_bytes(self.dc.holly[o..o + 4].try_into().unwrap())
    }

    pub fn set_reg(&mut self, off: u32, v: u32) {
        let o = HOLLY_PVR + off as usize;
        self.dc.holly[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// `ACCUCAST_TA_RECORD` ([`TaRecord`]): at a list init, write the stream recorded
    /// since the last, and start recording if this one is wanted.
    fn record_list_init(&mut self) {
        if let Some(rec) = self.ta_rec.take() {
            rec.write();
        }
        let Ok(v) = std::env::var("ACCUCAST_TA_RECORD") else { return };
        let Some((dir, which)) = v.rsplit_once(':') else { return };
        self.list_inits += 1;
        let n = self.list_inits;
        if !which.split(',').any(|w| w.trim().parse::<u32>().ok() == Some(n)) {
            return;
        }
        let _ = std::fs::create_dir_all(dir);
        let t0 = self.dc.now();
        let spg = &self.dc.spg;
        let line = spg.line_at(t0);
        let into = (1..8192).find(|&d| t0 < d || spg.line_at(t0 - d) != line).unwrap_or(1) - 1;
        self.ta_rec = Some(TaRecord {
            path: std::path::Path::new(dir).join(format!("ta_{n}.bin")),
            t0,
            line: line as u32,
            into: into as u32,
            regs: self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE].to_vec(),
            entries: Vec::new(),
        });
    }

    fn list_init(&mut self) {
        self.record_list_init();
        if let Some(ta) = self.ta.as_mut() {
            ta.finish(&mut self.dc.vram);
        }
        let cfg = TaConfig {
            isp_base: self.reg(r::TA_ISP_BASE) & 0x00FF_FFFC,
            isp_limit: self.reg(r::TA_ISP_LIMIT) & 0x00FF_FFFC,
            ol_base: self.reg(r::TA_OL_BASE) & 0x00FF_FFFC,
            ol_limit: self.reg(r::TA_OL_LIMIT) & 0x00FF_FFFC,
            next_opb_init: self.reg(r::TA_NEXT_OPB_INIT) & 0x00FF_FFFC,
            tile_x_max: 0,
            tile_y_max: 0,
            opb_words: [0; 5],
            opb_down: false,
            // The TA does not read the CORE's PARAM_BASE: entries are relative to
            // TA_ISP_BASE's 1 MB block (docs/ta-model.md, "Hardware behaviour").
            param_base: self.reg(r::TA_ISP_BASE) & 0x00F0_0000,
        }
        .with_regs(self.reg(r::TA_GLOB_TILE_CLIP), self.reg(r::TA_ALLOC_CTRL));
        let mut ta = Ta::new(cfg);
        // (The display's bursts carry on; their registers are looked at again.)
        if let Some(old) = self.ta.as_mut() {
            ta.bursts = std::mem::take(&mut old.bursts);
            ta.reads_key = old.reads_key;
            self.ta_face = old.face;
        }
        ta.face = self.ta_face;
        ta.list_init(&mut self.dc.vram);
        self.dc.ta_poly.clear();
        self.ta = Some(ta);
        self.raise_ta_errors();
        self.sync_ta_regs();
    }

    /// `SB_SDST` written: 1 starts Sort-DMA ([`SortDma`]), 0 stops it (it reads 1 until it
    /// has stopped).
    fn sort_dma_written(&mut self, v: u32) {
        let now = self.dc.now();
        match (&mut self.sd, v & 1) {
            (None, 1) => {
                let table = self.dc.holly32(SB_SDSTAW);
                // 0 is taken as 0x0800_0000 (§8.4.1).
                let table = if table == 0 { 0x0800_0000 } else { table & 0x07FF_FFE0 | 0x0800_0000 };
                let fetch = now + SD_START;
                let at = fetch + self.sd_table_read();
                self.sd = Some(SortDma { at, step: SdStep::Table, fetch, delivered: 0, table, last: table, reads: 0, stop_at: None });
            }
            (Some(d), 0) => {
                d.stop_at.get_or_insert(now);
                self.dc.set_holly32(SB_SDST, 1);
            }
            _ => {}
        }
    }

    /// What reading a start link table entry takes ([`SD_TABLE`]).
    fn sd_table_read(&self) -> u64 {
        if self.dc.holly32(SB_SDWLT) & 1 != 0 { SD_TABLE } else { SD_TABLE16 }
    }

    /// Sort-DMA's steps due by `now`.
    fn sort_dma(&mut self, now: u64) {
        while let Some(mut d) = self.sd.take() {
            if d.at > now {
                self.sd = Some(d);
                return;
            }
            let link = |s: &Self, e: u32| {
                let base = match s.dc.holly32(SB_SDBAAW) {
                    0 => 0x0800_0000,
                    b => b & 0x07FF_FFE0 | 0x0800_0000,
                };
                base.wrapping_add(if s.dc.holly32(SB_SDLAS) & 1 != 0 { e << 5 } else { e })
            };
            let stopped = |d: &SortDma, t: u64| d.stop_at.is_some_and(|s| s <= t);
            match d.step {
                SdStep::Table => {
                    // (Its step comes when the read is done: a stop before then cancels it.)
                    let wide = self.dc.holly32(SB_SDWLT) & 1 != 0;
                    let done = d.at;
                    if stopped(&d, done) {
                        d.step = SdStep::End { error: false };
                        d.at = if d.delivered != 0 { d.delivered } else { done + SD_STOP };
                    } else {
                        let e = if wide { self.dc.read32(d.table) } else { self.dc.read16(d.table) as u32 };
                        (d.last, d.reads, d.fetch) = (d.table, d.reads + 1, done);
                        d.table += if wide { 4 } else { 2 };
                        (d.step, d.at) = match e {
                            1 => (SdStep::Table, d.fetch + self.sd_table_read()),
                            2 if d.delivered == 0 => (SdStep::End { error: false }, d.fetch + SD_END),
                            2 => (SdStep::End { error: false }, d.delivered + SD_END),
                            e => (SdStep::Link(link(self, e)), d.fetch),
                        };
                    }
                }
                SdStep::Link(_) if stopped(&d, d.fetch) => {
                    d.step = SdStep::End { error: false };
                    d.at = d.delivered.max(d.fetch);
                }
                SdStep::Link(a) => {
                    d.fetch += SD_LINK;
                    d.step = match (0..4u32).find(|k| matches!(self.dc.read32(a + 32 * k) >> 29, 4 | 5)) {
                        Some(k) => {
                            let g = a + 32 * k;
                            let size = self.dc.read32(g + 24) & 0xFF;
                            SdStep::Lines { at: a, left: if size == 0 { 256 } else { size }, next: self.dc.read32(g + 28) }
                        }
                        // No global parameter: the parameter error, once the 128 bytes are
                        // sent (the console's TA had some of them).
                        None => SdStep::Lines { at: a, left: 4, next: SD_ERROR },
                    };
                    d.at = (d.fetch + SD_FETCH + SD_LAT).max(d.delivered + SD_LINE);
                }
                SdStep::Lines { at, left, next } => {
                    d.fetch += SD_FETCH;
                    let s = self.ta_clock.ready(d.at);
                    let line = self.dc.read_line(at);
                    self.bus_s = Some(s);
                    self.write_line(0x1000_0000, &line);
                    d.delivered = s;
                    (d.step, d.at) = if left > 1 {
                        (SdStep::Lines { at: at + 32, left: left - 1, next }, (d.fetch + SD_FETCH + SD_LAT).max(s + SD_LINE))
                    } else {
                        match next {
                            1 => (SdStep::Table, d.fetch + self.sd_table_read()),
                            2 => (SdStep::End { error: false }, s + SD_END),
                            SD_ERROR => (SdStep::End { error: true }, s),
                            n => (SdStep::Link(link(self, n)), d.fetch),
                        }
                    };
                }
                SdStep::End { error } => {
                    self.dc.set_holly32(SB_SDST, 0);
                    self.dc.set_holly32(SB_SDDIV, d.reads);
                    self.dc.set_holly32(SB_SDSTAW, (d.last & !31) + 32);
                    if d.stop_at.is_some() {
                    } else if error {
                        self.dc.intc.raise_error(SORT_DMA_ERROR);
                    } else {
                        self.dc.intc.raise_normal(SORT_DMA_END);
                    }
                    continue;
                }
            }
            self.sd = Some(d);
        }
    }

    fn sync_ta_regs(&mut self) {
        if let Some(ta) = &self.ta {
            let (cur, next) = (ta.isp_cur, ta.next_opb);
            self.set_reg(r::TA_ISP_CURRENT, cur);
            self.set_reg(r::TA_NEXT_OPB, next >> 2);
        }
    }

    /// Feed every complete parameter the FIFO holds (`dc.ta_poly`, where its words
    /// arrive) to the TA, and count the time it takes ([`TaClock`]): end-of-list
    /// interrupts come when the TA is done with the End Of List.
    fn drain_fifo(&mut self) {
        let Some(ta) = self.ta.as_mut() else {
            self.dc.ta_poly.clear();
            return;
        };
        if ta.reads_check || self.dc.now() + READS_AHEAD / 2 >= ta.reads_key.1 {
            update_reads(&self.dc, ta);
        }
        let words = &self.dc.ta_poly;
        let mut at = 0;
        while at < words.len() {
            let w0 = words[at];
            let n = ta.param_words(w0);
            if words.len() - at < n {
                if words.len() - at >= 8 {
                    ta.vertex_half(w0);
                }
                break;
            }
            let c = &mut self.ta_clock;
            if w0 >> 29 == 0 {
                // End Of List: once the binner is done, the tile area's ends are written
                // (its tiles' write-out, after `END`, waits for the display's bursts);
                // `END` goes on while the binner finishes a strip.
                let strip = ta.last_was_strip();
                let done = ta.bin_done_at(&mut self.dc.vram);
                c.free = if strip { (c.free + TaClock::END).max(done) } else { c.free.max(done) + TaClock::END };
                let tiles = ta.cfg.tiles() as u64 * TaClock::END_TILE_20;
                let held = ta.held(&mut ta.burst_index(c.free), c.free * 20, tiles);
                c.spend(held.div_ceil(20));
                ta.feed_at(&mut self.dc.vram, &words[at..at + n], c.free);
            } else {
                // The front end may first wait for the binner (`fe_room`): the parameter's
                // lines stay in the FIFO meanwhile.
                let t = ta.fe_room(&mut self.dc.vram, c.free, n, w0 >> 29 != 7);
                if t > c.free {
                    c.delay_last(n.div_ceil(8), t);
                    c.free = t;
                }
                ta.feed_at(&mut self.dc.vram, &words[at..at + n], c.free);
                let cost = match (w0 >> 29 == 7, n, ta.polygon()) {
                    (true, 8, true) if ta.textured() => TaClock::VERTEX_TEX,
                    (true, 16, true) => TaClock::VERTEX_64,
                    (true, 8, true) => TaClock::VERTEX_POLY,
                    (true, _, _) => TaClock::VERTEX * (n as u64 / 8).max(1),
                    (false, _, _) => TaClock::PARAM,
                };
                c.spend(cost);
            }
            for l in std::mem::take(&mut ta.list_done) {
                c.due.push_back((c.free, LIST_DONE_BIT[l]));
            }
            at += n;
        }
        self.dc.ta_poly.drain(..at);
        self.raise_ta_errors();
        self.sync_ta_regs();
    }

    /// Convert every whole macroblock the YUV FIFO holds ([`Yuv`]).
    fn drain_yuv(&mut self, t: u64) {
        let (k_line, k_out, k_irq, k_start) = (YUV_LINE, YUV_BLOCK, YUV_IRQ, YUV_START);
        let words = std::mem::take(&mut self.dc.ta_yuv);
        // A DMA's first line from idle: the start-up.
        let start = if std::mem::take(&mut self.yuv.idle) { k_start } else { 0 };
        // The engine takes the line once it is done with what came before.
        self.yuv.free = t.max(self.yuv.free) + start + k_line * (words.len() as u64).div_ceil(8);
        self.yuv.queued.push_back(self.yuv.free);
        self.yuv.buf.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        let ctrl = self.reg(r::TA_YUV_TEX_CTRL);
        let (us, vs) = ((ctrl & 0x3F) + 1, ((ctrl >> 8) & 0x3F) + 1);
        let (one_tex, yuv422) = (ctrl & (1 << 16) == 0, ctrl & (1 << 24) != 0);
        let size = if yuv422 { 512 } else { 384 };
        let base = self.reg(r::TA_YUV_TEX_BASE) & 0x00FF_FFF8;
        while self.yuv.buf.len() >= size {
            let mb: Vec<u8> = self.yuv.buf.drain(..size).collect();
            let k = self.yuv.done;
            let (mx, my) = (k % us, k / us);
            for y in 0..16usize {
                for x in 0..16usize {
                    let yb = (x / 8) + 2 * (y / 8);
                    let (yv, u, v) = if yuv422 {
                        // U0 V0 Y0 Y1 (rows 0-7), U1 V1 Y2 Y3 (rows 8-15).
                        let h = (y / 8) * 256;
                        let c = (y % 8) * 8 + x / 2;
                        (mb[h + 128 + (x / 8) * 64 + (y % 8) * 8 + x % 8], mb[h + c], mb[h + 64 + c])
                    } else {
                        let c = (y / 2) * 8 + x / 2;
                        (mb[128 + yb * 64 + (y % 8) * 8 + x % 8], mb[c], mb[64 + c])
                    };
                    let texel = (yv as u16) << 8 | if x % 2 == 0 { u } else { v } as u16;
                    let at = if one_tex {
                        ((my as usize * 16 + y) * us as usize * 16 + mx as usize * 16 + x) * 2
                    } else {
                        k as usize * 512 + (y * 16 + x) * 2
                    };
                    let a = (base as usize + at) & accucast_core::vram::VRAM_MASK as usize;
                    self.dc.vram.at(a, 2).copy_from_slice(&texel.to_le_bytes());
                }
            }
            self.yuv.done += 1;
            // Writing the block out holds the engine (the FIFO goes on taking lines), longer
            // while a render runs; the count goes up when the output is done.
            let t_out = self.yuv.free;
            let rendering = self.counting.is_some() || self.dc.render_tsp_due().is_some_and(|d| d > t_out);
            self.yuv.free += k_out + if rendering { YUV_BLOCK_RENDER } else { 0 };
            self.yuv.counting.push_back(self.yuv.free);
            if self.yuv.done == us * vs {
                self.yuv.done = 0;
                let at = self.yuv.free + k_irq;
                let due = &mut self.ta_clock.due;
                let i = due.iter().position(|d| d.0 > at).unwrap_or(due.len());
                due.insert(i, (at, YUV_DONE_BIT));
            }
        }
        self.yuv_count(self.dc.now());
    }

    /// `TA_YUV_TEX_CNT` as of `now`: the blocks whose output is done.
    fn yuv_count(&mut self, now: u64) {
        while self.yuv.counting.front().is_some_and(|&t| t <= now) {
            self.yuv.counting.pop_front();
            self.yuv.count = (self.yuv.count + 1) & 0x1FFF;
        }
        self.set_reg(r::TA_YUV_TEX_CNT, self.yuv.count);
    }

    /// Raise the end-of-list bits due by `now`.
    fn ta_due(&mut self, now: u64) {
        while let Some(&(t, b)) = self.ta_clock.due.front() {
            if t > now {
                break;
            }
            self.ta_clock.due.pop_front();
            self.dc.intc.raise_normal(b);
        }
    }

    fn raise_ta_errors(&mut self) {
        let Some(ta) = self.ta.as_mut() else { return };
        let mut errors = std::mem::take(&mut ta.errors);
        while errors != 0 {
            self.dc.intc.raise_error(errors.trailing_zeros());
            errors &= errors - 1;
        }
    }

    /// `STARTRENDER`: the frame goes to the renderer, and its done bits come when the
    /// console's would (`crate::timing`). The work is counted on the render thread; here
    /// only the earliest the render can end, from its tiles, is reckoned, and the count is
    /// taken there ([`System::resolve`]).
    fn start_render(&mut self) {
        // A render still being counted: its time first.
        self.resolve();
        if let Some(ta) = self.ta.as_mut() {
            ta.finish(&mut self.dc.vram);
        }
        self.dump_frame();
        let regs = RegDump(&self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]);
        let display = regs.get(r::FB_R_CTRL) & 1 != 0;
        // (The last render's frame may still be on its way: it lands if the region array
        // lies where it writes.)
        let tiles = crate::timing::tiles(&mut self.dc.vram, regs);
        let counted = self.renderer.render(&mut self.dc.vram, regs);
        self.renders += 1;
        let now = self.dc.now();
        self.check = now + crate::timing::earliest(tiles).max(1);
        self.counting = Some(Counting { start: now, display, counted });
    }

    /// `ACCUCAST_FRAME_DUMP=DIR:N,M,...` (or `DIR:off-runs`, below): at the STARTRENDER of renders N, M, ... (counted
    /// from 1 as the render log counts them), write VRAM (the 64-bit layout, 8 MB) to
    /// `DIR/frame_N.vram` and the PVR registers (0x2000 bytes from 0x005F8000) to
    /// `DIR/frame_N.regs`: a render to replay on the console (`hil/tests/frame_replay`).
    fn dump_frame(&mut self) {
        let Ok(v) = std::env::var("ACCUCAST_FRAME_DUMP") else { return };
        let Some((dir, which)) = v.rsplit_once(':') else { return };
        let n = self.renders + 1;
        let display = RegDump(&self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]).get(r::FB_R_CTRL) & 1 != 0;
        let after = std::mem::replace(&mut self.last_display, display);
        // "off-runs": the first render of each run with the display's reads off (a
        // pvr_timing scene's display-off repeats).
        let wanted = if which == "off-runs" { !display && after } else { which.split(',').any(|w| w.trim().parse::<u64>().ok() == Some(n as u64)) };
        if !wanted {
            return;
        }
        self.dc.vram.settle();
        let base = std::path::Path::new(dir);
        let _ = std::fs::create_dir_all(base);
        let vram = std::fs::write(base.join(format!("frame_{n}.vram")), self.dc.vram.as_bytes());
        let regs = std::fs::write(base.join(format!("frame_{n}.regs")), &self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]);
        eprintln!("frame dump: render {n} to {dir} ({:?}, {:?})", vram.is_ok(), regs.is_ok());
    }

    /// Take the render's count and schedule its done bits.
    fn resolve(&mut self) {
        let Some(c) = self.counting.take() else { return };
        self.check = u64::MAX;
        let t0 = std::time::Instant::now();
        let work = c.counted.take();
        let waited = t0.elapsed();
        self.renderer.waited_for_count(waited);
        let spg = &self.dc.spg;
        // (Never before now: `earliest` is a bound, so this would be a fault of it.)
        let now = self.dc.now();
        // The display reads a framebuffer line on each of the picture's lines: from
        // `VO_STARTY` (each field's own), `FB_R_SIZE`'s lines, twice each with line
        // doubling (`hil/tests/pvr_timing` round 13: PAL's renders are slowed from count 90
        // to 570 interlaced and line 45 to 285 at 240 lines, VGA's 320x240 from 40 to 520;
        // not `SPG_VBLANK`'s range).
        let (first, lines) = picture_lines(&RegDump(&self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]));
        let reading = |t: u64| {
            let (k, second) = spg.field_line_at(t);
            let first = first[second as usize];
            c.display && k >= first && k < first + lines
        };
        // (And as often as the lines come: `timing::VGA_LINE` cycles apart on VGA.)
        let rate = crate::timing::VGA_LINE / spg.line_cycles();
        let at = crate::timing::done_at_rate(&work, c.start, reading, rate).map(|t| t.max(now));
        if std::env::var_os("ACCUCAST_RENDER_LOG").is_some() {
            // The sums over the tiles of each stage's cycles, translucent passes and
            // punch-through layers, and how many tiles each stage bounds.
            let mut sum = [0.0f64; 3];
            let (mut tr, mut pt, mut bound) = (0, 0, [0u32; 3]);
            for t in &work.tiles {
                let v = [t.isp, t.tsp, t.mem];
                for (s, x) in sum.iter_mut().zip(v) {
                    *s += x;
                }
                (tr, pt) = (tr + t.tr, pt + t.pt);
                let m = if v[0] >= v[1] && v[0] >= v[2] { 0 } else if v[1] >= v[2] { 1 } else { 2 };
                bound[m] += 1;
            }
            eprintln!(
                "render {}: sums ISP {:.0} TSP {:.0} memory {:.0}; tiles bound by each {:?}; {tr} translucent passes, {pt} punch-through layers; ISP_FEED_CFG {:08x} FB_W_CTRL {:08x}",
                self.renders, sum[0], sum[1], sum[2], bound,
                RegDump(&self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]).get(r::ISP_FEED_CFG),
                RegDump(&self.dc.holly[HOLLY_PVR..HOLLY_PVR + r::PVR_REG_DUMP_SIZE]).get(r::FB_W_CTRL)
            );
            eprintln!(
                "render {} at {} line {} display {}: {} tiles, done in {} (ISP {}); taken at {} after {} us; counted in {} us",
                self.renders,
                c.start,
                spg.line_at(c.start),
                c.display,
                work.tiles.len(),
                at[2] - c.start,
                at[1] - c.start,
                now - c.start,
                waited.as_micros(),
                c.counted.spent_us.load(std::sync::atomic::Ordering::Relaxed)
            );
        }
        self.render_cycles += at[2].saturating_sub(c.start);
        self.render_tiles += work.tiles.len() as u64;
        self.dc.schedule_render_done(at);
    }

    /// A 32-bit write landed in the PVR register block.
    fn pvr_write(&mut self, off: u32, v: u32) {
        if let Some(rec) = self.ta_rec.as_mut() {
            if (r::TA_OL_BASE..=r::TA_NEXT_OPB_INIT).contains(&off) && off != r::TA_LIST_INIT {
                let now = self.dc.now();
                rec.push(now, now, 4, &[off, v]);
            }
        }
        match off {
            // Both read back as 0 on the console (tri_textured's register dump).
            r::TA_LIST_INIT => {
                self.set_reg(off, 0);
                if v & 0x8000_0000 != 0 {
                    self.list_init();
                }
            }
            // Reads 0 (`hil/tests/ta_features`, `lc_basic`). What it does is in
            // `Ta::set_layout`'s note: a list opened again starts afresh without it too.
            r::TA_LIST_CONT => self.set_reg(off, 0),
            r::STARTRENDER => {
                self.set_reg(off, 0);
                self.start_render();
            }
            // Bits 3-0 are not kept: every fixture reads them 0, KallistiOS's
            // pvr_set_zclip(0.0001) writes 0x38D1B717 and bruces_balls read 0x38D1B710.
            r::ISP_BACKGND_D => self.set_reg(off, v & 0xFFFF_FFF0),
            r::TA_ISP_LIMIT => {
                if let Some(ta) = self.ta.as_mut() {
                    ta.set_isp_limit(v & 0x00FF_FFFC);
                }
            }
            // The TA compares the limit with its pointer as it runs (ta::Ta::set_ol_limit).
            r::TA_OL_LIMIT => {
                if let Some(ta) = self.ta.as_mut() {
                    ta.set_ol_limit(v & 0x00FF_FFFC);
                }
                self.raise_ta_errors();
            }
            // The TA goes by these as it works, not only at the list init (`Ta::set_layout`).
            r::TA_OL_BASE | r::TA_GLOB_TILE_CLIP | r::TA_ALLOC_CTRL => {
                let (base, clip, alloc) = (self.reg(r::TA_OL_BASE) & 0x00FF_FFFC, self.reg(r::TA_GLOB_TILE_CLIP), self.reg(r::TA_ALLOC_CTRL));
                if let Some(ta) = self.ta.as_mut() {
                    ta.set_layout(&mut self.dc.vram, base, clip, alloc);
                }
            }
            r::SOFTRESET if v & 1 != 0 => {
                if let Some(old) = self.ta.take() {
                    self.ta_face = old.face;
                }
                self.dc.ta_poly.clear();
                // The YUV converter too: its part block, position and count.
                self.yuv = Yuv::default();
                self.set_reg(r::TA_YUV_TEX_CNT, 0);
            }
            _ => {}
        }
    }
}

impl PhysMem for System {
    fn ch2_lines(&mut self, start: Option<(u64, u32)>) {
        self.ch2 = start.is_some();
        if let (Some((t, n)), Some(rec)) = (start, self.ta_rec.as_mut()) {
            rec.push(t, t, 3, &[n]);
        }
    }
    fn irl(&self, imask: u32) -> Option<u32> {
        self.dc.irl(imask)
    }
    #[inline(always)]
    fn advance(&mut self, now: u64) {
        if now >= self.check {
            self.resolve();
        }
        if !self.ta_clock.due.is_empty() {
            self.ta_due(now);
        }
        if self.sd.is_some() {
            self.sort_dma(now);
        }
        self.dc.advance(now)
    }
    fn next_event(&self) -> Option<u64> {
        let mut own = self.ta_clock.due.front().map_or(self.check, |d| d.0.min(self.check));
        if let Some(d) = &self.sd {
            own = own.min(d.at);
        }
        match self.dc.next_event() {
            Some(t) => Some(t.min(own)),
            None => (own != u64::MAX).then_some(own),
        }
    }
    fn io_writes(&self) -> u64 {
        self.dc.io_writes()
    }
    fn locked_up(&self) -> Option<&'static str> {
        self.dc.locked_up()
    }
    fn take_dreq(&mut self) -> Option<accucast_core::sh4::dmac::Ch2Request> {
        let r = self.dc.take_dreq();
        if let Some(q) = &r {
            self.yuv.dma = in_yuv_fifo(q.dest & 0x1FFF_FFFF);
        }
        r
    }
    fn dreq_done(&mut self, req: accucast_core::sh4::dmac::Ch2Request, n: u32) {
        self.yuv.dma = false;
        self.dc.dreq_done(req, n)
    }
    fn read8(&mut self, a: u32) -> u8 {
        self.dc.read8(a)
    }
    fn read16(&mut self, a: u32) -> u16 {
        self.dc.read16(a)
    }
    fn read32(&mut self, a: u32) -> u32 {
        if a & 0x1FFF_FFFF == PVR_BASE + r::TA_YUV_TEX_CNT && !self.yuv.counting.is_empty() {
            let now = self.dc.now();
            self.yuv_count(now);
        }
        // The binner moves `TA_NEXT_OPB` as it links blocks: what it has done by now
        // (`hil/tests/ta_features`, `cache_one_9`: a link taken by the last parameter).
        if a & 0x1FFF_FFFF == PVR_BASE + r::TA_NEXT_OPB {
            if let Some(ta) = self.ta.as_mut() {
                let now = self.dc.now();
                ta.bin_to(&mut self.dc.vram, now);
                self.sync_ta_regs();
            }
        }
        self.dc.read32(a)
    }
    fn bus_ready(&mut self, p: u32, n: usize, write: bool, at: u64) -> u64 {
        if write && in_ta_fifo(p & 0x1FFF_FFFF) {
            self.ta_issue = at;
            return self.ta_clock.ready(at);
        }
        if write && in_yuv_fifo(p & 0x1FFF_FFFF) {
            let y = &mut self.yuv;
            // The start-up is a DMA's, once, on its first line.
            y.idle = std::mem::take(&mut y.dma) && at > y.free;
            // A line goes into the FIFO once it has room: the engine is done with all but
            // the last `fifo - 1` lines.
            while y.queued.front().is_some_and(|&d| d <= at) {
                y.queued.pop_front();
            }
            return if y.queued.len() < YUV_FIFO { at } else { y.queued[y.queued.len() - YUV_FIFO] };
        }
        self.dc.bus_ready(p, n, write, at)
    }
    fn bus_start(&mut self, s: u64) {
        self.bus_s = Some(s);
        self.dc.bus_start(s)
    }
    fn read_held(&mut self) -> u64 {
        self.dc.read_held()
    }
    fn read_line(&mut self, a: u32) -> [u8; accucast_core::sh4::cache::LINE] {
        self.dc.read_line(a)
    }
    fn ram_store(&mut self, p: u32, n: usize, v: u32) -> bool {
        self.dc.ram_store(p, n, v)
    }
    fn ram_base(&self) -> *const u8 {
        self.dc.ram_base()
    }
    fn prefetch_line(&self, a: u32) {
        self.dc.prefetch_line(a)
    }
    fn write_line(&mut self, a: u32, d: &[u8; accucast_core::sh4::cache::LINE]) {
        let p = a & 0x1FFF_FFFF;
        if in_ta_fifo(p) {
            // A store queue's burst or a DMA's unit: the line's eight words arrive in the
            // one bus operation, and the TA takes what they complete.
            self.dc.write_line(a, d);
            self.ta_words += (accucast_core::sh4::cache::LINE / 4) as u64;
            let t = self.bus_s.take().unwrap_or_else(|| self.dc.now());
            if let Some(rec) = self.ta_rec.as_mut() {
                let w: Vec<u32> = d.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
                rec.push(if self.ch2 { t } else { self.ta_issue.min(t) }, t, self.ch2 as u32, &w);
            }
            self.ta_clock.arrive(t);
            self.drain_fifo();
        } else if (PVR_BASE..PVR_END).contains(&p) {
            for i in 0..accucast_core::sh4::cache::LINE / 4 {
                let w = u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
                self.write32(a + i as u32 * 4, w);
            }
        } else {
            self.dc.write_line(a, d);
            if in_yuv_fifo(p) {
                let t = self.bus_s.take().unwrap_or_else(|| self.dc.now());
                self.drain_yuv(t);
            }
        }
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.dc.write8(a, v)
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.dc.write16(a, v)
    }
    fn write32(&mut self, a: u32, v: u32) {
        let p = a & 0x1FFF_FFFF;
        self.dc.write32(a, v);
        if in_ta_fifo(p) {
            self.ta_words += 1;
            // Single words: the FIFO counts a line when its eighth word is in.
            let t = self.bus_s.take().unwrap_or_else(|| self.dc.now());
            if let Some(rec) = self.ta_rec.as_mut() {
                rec.push(self.ta_issue.min(t), t, 2, &[v]);
            }
            if self.ta_words % 8 == 0 {
                self.ta_clock.arrive(t);
            }
            self.drain_fifo();
        } else if (PVR_BASE..PVR_END).contains(&p) {
            self.pvr_write(p - PVR_BASE, v);
        } else if p == SB_SDST {
            self.sort_dma_written(v);
        } else if in_yuv_fifo(p) {
            let t = self.bus_s.take().unwrap_or_else(|| self.dc.now());
            self.drain_yuv(t);
        }
    }
}

/// What a save state file holds after its header ([`save_state`]).
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    /// The machine, all but what is below and what the host makes ([`accucast_core::state`]).
    machine: Vec<u8>,
    /// The sound chip ([`accucast_core::aica::Aica::save_state`]).
    aica: Vec<u8>,
    /// The Maple devices' own states ([`Dreamcast::device_states`]).
    devices: Vec<(usize, usize, Vec<u8>)>,
}

/// What a save state starts with, and its format's version.
pub const STATE_MAGIC: &[u8; 16] = b"accucast state\0\0";

/// The console's state now, for [`load_state`]: a render on its way lands first, and the
/// sound chip is brought to where the CPU has sent it.
pub fn save_state(m: &mut accucast_core::machine::Machine<System>) -> Vec<u8> {
    use accucast_core::state;
    m.mem().dc.settle_vram();
    m.pipe.fold_events();
    let aica = m.mem().dc.aica.save_state();
    let devices = m.mem().dc.device_states();
    // While no performance counter runs the event totals are never read (a counter that
    // starts counts from the totals then), and the fast core does not keep them: they
    // go in as 0, so that a state does not depend on which core counted what.
    let kept = (!m.pipe.counting()).then(|| std::mem::replace(&mut m.pipe.events, [0; 64]));
    let machine = state::to_bytes(&*m).expect("the machine's state");
    if let Some(e) = kept {
        m.pipe.events = e;
    }
    let mut out = STATE_MAGIC.to_vec();
    out.extend(state::VERSION.to_le_bytes());
    out.extend(state::to_bytes(&Saved { machine, aica, devices }).expect("the state"));
    out
}

/// Put the console in `m` (built from the run's flags, before it has run) in the state
/// `b` holds ([`save_state`]); what the host made for the run (the display, disc, devices,
/// threads) stays the run's. Running on is as if the state's run had not stopped.
pub fn load_state(m: &mut accucast_core::machine::Machine<System>, b: &[u8]) -> Result<(), accucast_core::state::Error> {
    use accucast_core::state::{self, Error};
    let Some(rest) = b.strip_prefix(STATE_MAGIC.as_slice()) else {
        return Err(Error("not an accucast save state".into()));
    };
    let (v, rest) = rest.split_at_checked(4).ok_or_else(|| Error("the state ends early".into()))?;
    let v = u32::from_le_bytes(v.try_into().unwrap());
    if v != state::VERSION {
        return Err(Error(format!("a version {v} state; this build reads version {}", state::VERSION)));
    }
    let saved: Saved = state::from_bytes(rest)?;
    let mut new: accucast_core::machine::Machine<System> = state::from_bytes(&saved.machine)?;
    {
        let (ns, os) = (new.mem(), m.mem());
        ns.dc.adopt_host(&mut os.dc, &saved.aica, &saved.devices)?;
        std::mem::swap(&mut ns.renderer, &mut os.renderer);
    }
    new.dcload.adopt_host(&mut m.dcload);
    // A fast core like the run's, with nothing generated yet.
    new.fast = m.fast.take().map(|f| {
        let mut n = accucast_core::sh4::fast::FastCore::new();
        (n.jit, n.no_chain, n.trace) = (f.jit, f.no_chain, f.trace);
        Box::new(n)
    });
    *m = new;
    Ok(())
}

/// Where two save states differ: each field whose bytes differ, how many of them, and
/// the first such byte's offset in it and values. For finding what a load did not
/// bring back (two states of the same run at the same step must be the same).
pub fn diff_states(a: &[u8], b: &[u8]) -> Result<Vec<String>, accucast_core::state::Error> {
    use accucast_core::state::{self, Error};
    let parse = |x: &[u8]| -> Result<Saved, Error> {
        let x = x.strip_prefix(STATE_MAGIC.as_slice()).ok_or_else(|| Error("not an accucast save state".into()))?;
        state::from_bytes(x.get(4..).ok_or_else(|| Error("the state ends early".into()))?)
    };
    let (sa, sb) = (parse(a)?, parse(b)?);
    let mut out = Vec::new();
    let part = |out: &mut Vec<String>, name: &str, (xa, pa): (Vec<u8>, Vec<(usize, String)>), xb: Vec<u8>| {
        if xa.len() != xb.len() {
            out.push(format!("{name}: {} bytes against {} (the rest is not compared)", xa.len(), xb.len()));
        }
        // field -> (differing bytes, first offset, values there)
        let mut fields: Vec<(String, usize, usize, u8, u8)> = Vec::new();
        let mut k = 0;
        for o in 0..xa.len().min(xb.len()) {
            if xa[o] == xb[o] {
                continue;
            }
            while k + 1 < pa.len() && pa[k + 1].0 <= o {
                k += 1;
            }
            let path = pa.get(k).map_or("", |p| p.1.as_str());
            // An element index past the field's own name is dropped, so that a run of
            // differing elements counts as one field.
            let field = path.split(".[").next().unwrap_or(path).to_string();
            match fields.last_mut() {
                Some(f) if f.0 == field => f.1 += 1,
                _ => fields.push((field, 1, o - pa.get(k).map_or(0, |p| p.0), xa[o], xb[o])),
            }
        }
        let mut merged: Vec<(String, usize, usize, u8, u8)> = Vec::new();
        for f in fields {
            match merged.iter_mut().find(|m| m.0 == f.0) {
                Some(m) => m.1 += f.1,
                None => merged.push(f),
            }
        }
        for (f, n, at, x, y) in merged {
            out.push(format!("{name}.{f}: {n} bytes differ (first at +{at}: {x:02x} / {y:02x})"));
        }
    };
    let ma: accucast_core::machine::Machine<System> = state::from_bytes(&sa.machine)?;
    let mb: accucast_core::machine::Machine<System> = state::from_bytes(&sb.machine)?;
    part(&mut out, "machine", state::to_bytes_with_paths(&ma)?, state::to_bytes(&mb)?);
    let (ea, eb) = (ma.pipe.event_totals(), mb.pipe.event_totals());
    for m in 0..64 {
        if ea[m] != eb[m] {
            out.push(format!("  PMU event mode {m:#04x}: {} / {}", ea[m], eb[m]));
        }
    }
    #[derive(serde::Deserialize)]
    struct AicaState {
        sent: u64,
        reached: u64,
        bound: u64,
        log: Vec<(u64, bool)>,
        chip: Vec<u8>,
    }
    let (aa, ab): (AicaState, AicaState) = (state::from_bytes(&sa.aica)?, state::from_bytes(&sb.aica)?);
    if (aa.sent, aa.reached, aa.bound, &aa.log) != (ab.sent, ab.reached, ab.bound, &ab.log) {
        out.push(format!("aica: sent {} / {}, reached {} / {}, bound {} / {}, line log {:?} / {:?}", aa.sent, ab.sent, aa.reached, ab.reached, aa.bound, ab.bound, aa.log, ab.log));
    }
    let ca: accucast_core::aica::Chip = state::from_bytes(&aa.chip)?;
    let cb: accucast_core::aica::Chip = state::from_bytes(&ab.chip)?;
    part(&mut out, "aica.chip", state::to_bytes_with_paths(&ca)?, state::to_bytes(&cb)?);
    if sa.devices != sb.devices {
        out.push("maple devices differ".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use accucast_core::machine::Machine;
    use accucast_core::maple::controller::Controller;

    /// A state that does not fit the run (a pad the run lacks) is refused before anything
    /// changes, so the window can load into a running console and keep it on a refusal;
    /// one that fits loads.
    #[test]
    fn a_state_that_does_not_fit_leaves_the_run_as_it_was() {
        let Ok(s) = System::new() else { return eprintln!("no Vulkan device: skipped") };
        let mut saved = Machine::new(s);
        saved.mem().dc.maple.ports[0] = Some(Box::new(Controller::new().0));
        saved.cycles = 1234;
        let state = save_state(&mut saved);

        let mut run = Machine::new(System::new().unwrap());
        run.mem().dc.rom = vec![7; 16];
        assert!(load_state(&mut run, &state).is_err());
        assert_eq!(run.mem().dc.rom, vec![7; 16], "the run keeps its ROM");
        assert_eq!(run.cycles, 0);

        run.mem().dc.maple.ports[0] = Some(Box::new(Controller::new().0));
        load_state(&mut run, &state).unwrap();
        assert_eq!(run.cycles, 1234);
        assert_eq!(run.mem().dc.rom, vec![7; 16], "the run's ROM, adopted");
        assert!(run.mem().dc.maple.ports[0].is_some());
    }

    /// The YUV converter: two YUV420 macroblocks into one 32x16 texture at the base,
    /// texel pairs Y0<<8|U and Y1<<8|V, the count and the end interrupt after the second.
    /// A device's hold on a read (here texture memory's while a PVR-DMA copy runs) reaches
    /// the CPU through the system.
    #[test]
    fn a_devices_read_hold_reaches_the_cpu() {
        use accucast_core::pvr_dma as pd;
        let Ok(mut s) = System::new() else { return eprintln!("no Vulkan device: skipped") };
        s.write32(pd::APRO, 0x6702_007F);
        s.write32(pd::STAP, 0x0460_0000);
        s.write32(pd::STAR, 0x0CC1_0000);
        s.write32(pd::LEN, 4096);
        s.write32(pd::DIR, 1);
        s.write32(pd::EN, 1);
        s.write32(pd::ST, 1);
        s.read32(0x0470_0000);
        assert_eq!(s.read_held(), pd::slow::VRAM_READ[1].cpu);
        assert_eq!(s.read_held(), 0, "taken");
    }

    /// The TA's face colours outlive a `SOFTRESET` and the list init after it
    /// (`hil/tests/ta_features`, `tv_float_v8`).
    #[test]
    fn the_face_colours_outlive_a_ta_reset() {
        let Ok(mut s) = System::new() else { return eprintln!("no Vulkan device: skipped") };
        s.write32(PVR_BASE + r::TA_ALLOC_CTRL, 1);
        s.write32(PVR_BASE + r::TA_LIST_INIT, 0x8000_0000);
        // An intensity mode 1 header with Offset, 64 bytes: face colours in words 8..16.
        let mut h = vec![0x8080_0026u32, 0xE000_0000, 0, 0, 0, 0, 0, 0];
        h.extend([1.0f32, 0.2, 0.6, 0.8, 0.5, 0.9, 0.3, 0.1].map(f32::to_bits));
        for w in h {
            s.write32(0x1000_0000, w);
        }
        s.read32(PVR_BASE + r::TA_ISP_CURRENT);
        s.write32(PVR_BASE + r::SOFTRESET, 1);
        s.write32(PVR_BASE + r::SOFTRESET, 0);
        s.write32(PVR_BASE + r::TA_LIST_INIT, 0x8000_0000);
        assert_eq!(s.ta.as_ref().unwrap().face, [[1.0, 0.2, 0.6, 0.8], [0.5, 0.9, 0.3, 0.1]]);
    }

    /// `TA_OL_BASE` written after an End Of List moves the list's next pass, with no list
    /// init (`hil/tests/ta_features`, `lc_none`); `TA_LIST_CONT` reads 0 (`lc_basic`).
    #[test]
    fn the_object_list_base_goes_as_written() {
        let Ok(mut s) = System::new() else { return eprintln!("no Vulkan device: skipped") };
        s.write32(PVR_BASE + r::TA_OL_BASE, 0x0010_0000);
        s.write32(PVR_BASE + r::TA_NEXT_OPB_INIT, 0x0011_0000);
        s.write32(PVR_BASE + r::TA_OL_LIMIT, 0x0020_0000);
        s.write32(PVR_BASE + r::TA_ISP_LIMIT, 0x0010_0000);
        s.write32(PVR_BASE + r::TA_ALLOC_CTRL, 1);
        s.write32(PVR_BASE + r::TA_GLOB_TILE_CLIP, 0x0001_0003);
        s.write32(PVR_BASE + r::TA_LIST_INIT, 0x8000_0000);
        let tri = |x: f32| {
            let mut w = vec![0x808C_0002u32, 0xE000_0000, 0, 0, 0, 0, 0, 0];
            for k in 0..3u32 {
                let (dx, dy) = [(0.0, 0.0), (16.0, 0.0), (0.0, 16.0)][k as usize];
                w.extend([0xE000_0000 | (k == 2) as u32 * (1 << 28), (x + dx).to_bits(), (4.0f32 + dy).to_bits(), 1f32.to_bits(), 0, 0, 0xFF00_0000 + k, 0]);
            }
            w.extend([0; 8]);
            w
        };
        for w in tri(4.0) {
            s.write32(0x1000_0000, w);
        }
        s.read32(PVR_BASE + r::TA_ISP_CURRENT);
        s.write32(PVR_BASE + r::TA_OL_BASE, 0x0010_0100);
        s.write32(PVR_BASE + r::TA_LIST_CONT, 0x8000_0000);
        assert_eq!(s.read32(PVR_BASE + r::TA_LIST_CONT), 0);
        for w in tri(36.0) {
            s.write32(0x1000_0000, w);
        }
        s.read32(PVR_BASE + r::TA_ISP_CURRENT);
        let vram = &s.dc.vram;
        assert_eq!((vram.read32_32(0x0010_0000), vram.read32_32(0x0010_0004)), (0x8020_0000, 0xF000_0000));
        assert_eq!((vram.read32_32(0x0010_0100), vram.read32_32(0x0010_0120)), (0xF000_0000, 0x8020_000F));
    }

    /// A system with the TA set up (opaque blocks of 8 words, 4 x 2 tiles) and Sort-DMA's
    /// table at 0x0CD4_0000, its polygons from 0x0CD0_0000: `chain` triangles in tile 0,
    /// 160 bytes apart, each linking the next, the last with an End Of List after it and
    /// the End Of DMA code. `wide`: 32-bit table entries, else 16-bit with links over 32.
    fn sort_dma_system(chain: u32, wide: bool) -> Option<System> {
        let Ok(mut s) = System::new() else {
            eprintln!("no Vulkan device: skipped");
            return None;
        };
        s.write32(PVR_BASE + r::TA_OL_BASE, 0x0010_0000);
        s.write32(PVR_BASE + r::TA_NEXT_OPB_INIT, 0x0011_0000);
        s.write32(PVR_BASE + r::TA_OL_LIMIT, 0x0020_0000);
        s.write32(PVR_BASE + r::TA_ISP_LIMIT, 0x0010_0000);
        s.write32(PVR_BASE + r::TA_ALLOC_CTRL, 1);
        s.write32(PVR_BASE + r::TA_GLOB_TILE_CLIP, 0x0001_0003);
        s.write32(PVR_BASE + r::TA_LIST_INIT, 0x8000_0000);
        let link = |a: u32| if wide { a } else { a / 32 };
        for i in 0..chain {
            let a = 0x0CD0_0000 + 160 * i;
            let last = i + 1 == chain;
            let mut w = vec![0x808C_0002u32, 0xE000_0000, 0, 0, 0, 0, if last { 5 } else { 4 }, if last { 2 } else { link(160 * (i + 1)) }];
            for k in 0..3u32 {
                let (dx, dy) = [(0.0, 0.0), (16.0, 0.0), (0.0, 16.0)][k as usize];
                w.extend([0xE000_0000 | (k == 2) as u32 * (1 << 28), (4.0f32 + dx).to_bits(), (4.0f32 + dy).to_bits(), 1f32.to_bits(), 0, 0, 0xFF00_0000 + k, 0]);
            }
            if last {
                w.extend([0; 8]);
            }
            for (j, v) in w.into_iter().enumerate() {
                s.write32(a + 4 * j as u32, v);
            }
        }
        if wide {
            s.write32(0x0CD4_0000, 0);
        } else {
            s.write16(0x0CD4_0000, 0);
        }
        s.write32(SB_SDSTAW, 0x0CD4_0000);
        s.write32(SB_SDBAAW, 0x0CD0_0000);
        s.write32(SB_SDWLT, wide as u32);
        s.write32(SB_SDLAS, !wide as u32);
        Some(s)
    }

    /// Sort-DMA sends its chain to the TA and ends with `ISTNRM` bit 20, `SB_SDST` 0,
    /// `SB_SDDIV` the table entries read and `SB_SDSTAW` the table's next line
    /// (`hil/tests/ta_features`, `sd_chain_8`, `sd_16_shift`).
    #[test]
    fn sort_dma_sends_its_chain_to_the_ta() {
        for wide in [true, false] {
            let Some(mut s) = sort_dma_system(8, wide) else { return };
            s.write32(SB_SDST, 1);
            assert!(s.next_event().is_some_and(|t| t <= SD_START + SD_TABLE16), "its first step is an event");
            let end = if wide { 1_319 } else { 1_357 };
            s.advance(end - 1);
            assert_eq!((s.read32(SB_SDST), s.read32(0x005F_6900) >> SORT_DMA_END & 1), (1, 0), "under way");
            s.advance(end);
            assert_eq!(s.read32(0x005F_6900) >> SORT_DMA_END & 1, 1, "ended at {end}");
            assert_eq!((s.read32(SB_SDST), s.read32(SB_SDDIV), s.read32(SB_SDSTAW)), (0, 1, 0x0CD4_0020));
            assert_eq!(s.read32(PVR_BASE + r::TA_ISP_CURRENT), 8 * 60, "eight records");
            s.advance(end + 5_000);
            assert_eq!(s.read32(0x005F_6900) >> 7 & 1, 1, "the End Of List, once the TA is done");
        }
    }

    /// A size of 0 is 256 lines (manual §2.6.5.3: 8,192 bytes), not measured on the console.
    #[test]
    fn a_sort_dma_size_of_0_is_256_lines() {
        let Some(mut s) = sort_dma_system(1, true) else { return };
        s.write32(0x0CD0_0018, 0);
        s.write32(SB_SDST, 1);
        // Start and table entry, the global parameter, the first line's way to the TA, 256
        // lines at the delivery's pace (the zeros after the triangle are End Of List
        // parameters to the TA, whose FIFO holds the rest back: later still).
        s.advance(SD_START + SD_TABLE + SD_LINK + SD_FETCH + SD_LAT + 256 * SD_LINE - 1);
        assert_eq!(s.read32(SB_SDST), 1);
        let mut t = 0;
        while s.read32(SB_SDST) != 0 {
            t += 100;
            s.advance(t);
        }
        // The TA's FIFO held it back: 256 lines alone would have ended by 5,500.
        assert!(t > 20_000, "ended at {t}");
    }

    /// No global parameter in a polygon's first 128 bytes: `ISTERR` bit 28 and no end bit
    /// (`hil/tests/ta_features`, `sd_param_error`).
    #[test]
    fn sort_dma_without_a_global_parameter_is_its_parameter_error() {
        let Some(mut s) = sort_dma_system(1, true) else { return };
        for i in 0..8 {
            s.write32(0x0CD0_0000 + 4 * i, 0xE000_0000 * (i % 8 == 0) as u32);
        }
        s.write32(SB_SDST, 1);
        s.advance(10_000);
        assert_eq!(s.read32(0x005F_6908) >> SORT_DMA_ERROR & 1, 1);
        assert_eq!((s.read32(0x005F_6900) >> SORT_DMA_END & 1, s.read32(SB_SDST)), (0, 0));
    }

    /// `SB_SDST` = 0 stops it once the polygon it is sending is sent, with no end bit; it
    /// reads 1 until then (`hil/tests/ta_features`, `sd_abort`).
    #[test]
    fn sort_dma_stops_when_told() {
        let Some(mut s) = sort_dma_system(8, true) else { return };
        s.write32(SB_SDST, 1);
        s.advance(300);
        s.write32(SB_SDST, 0);
        assert_eq!(s.read32(SB_SDST), 1, "not stopped yet");
        s.advance(10_000);
        assert_eq!((s.read32(SB_SDST), s.read32(0x005F_6900) >> SORT_DMA_END & 1), (0, 0));
        // The polygons whose fetch began before the stop: those from 70, 170 and 270.
        assert_eq!(s.read32(PVR_BASE + r::TA_ISP_CURRENT), 3 * 60, "three polygons");
        // A stop before the table read is done: no entry read, nothing sent.
        let Some(mut s) = sort_dma_system(8, true) else { return };
        s.write32(SB_SDST, 1);
        s.advance(50);
        s.write32(SB_SDST, 0);
        s.advance(10_000);
        assert_eq!((s.read32(SB_SDST), s.read32(SB_SDDIV), s.read32(PVR_BASE + r::TA_ISP_CURRENT)), (0, 0, 0));
    }

    #[test]
    fn yuv420_macroblocks_become_a_yuv422_texture() {
        let Ok(mut s) = System::new() else { return eprintln!("no Vulkan device: skipped") };
        s.write32(PVR_BASE + r::TA_YUV_TEX_CTRL, 0x0000_0001); // 2x1 macroblocks, YUV420, one texture
        s.write32(PVR_BASE + r::TA_YUV_TEX_BASE, 0x0010_0000);
        // Macroblock k: U = 10k + ux, V = 100 + uy, Y = x + 16y (as bytes).
        let mb = |k: u8| {
            let mut b = vec![0u8; 384];
            for uy in 0..8 {
                for ux in 0..8 {
                    b[uy * 8 + ux] = 10 * k + ux as u8;
                    b[64 + uy * 8 + ux] = 100 + uy as u8;
                }
            }
            for y in 0..16 {
                for x in 0..16 {
                    b[128 + ((x / 8) + 2 * (y / 8)) * 64 + (y % 8) * 8 + x % 8] = (x + 16 * y) as u8;
                }
            }
            b
        };
        for k in 0..2u8 {
            for w in mb(k).chunks_exact(4) {
                s.write32(0x1080_0000, u32::from_le_bytes(w.try_into().unwrap()));
            }
            // The count and the end interrupt (only after the last block) once their time
            // is up.
            let done = s.yuv.free + YUV_IRQ;
            s.advance(done);
            s.yuv_count(done);
            assert_eq!(s.reg(r::TA_YUV_TEX_CNT), k as u32 + 1);
            assert_eq!(s.dc.intc.istnrm() >> YUV_DONE_BIT & 1, k as u32, "end interrupt only after the last block");
        }
        let texel = |x: usize, y: usize| {
            let a = 0x10_0000 + (y * 32 + x) * 2;
            let b = s.dc.vram.as_bytes()[a..a + 2].to_vec();
            u16::from_le_bytes([b[0], b[1]])
        };
        for (x, y) in [(0, 0), (1, 0), (6, 3), (15, 15), (16, 0), (17, 9), (31, 15)] {
            let (k, lx) = (x / 16, x % 16);
            let yv = (lx + 16 * y) as u16;
            let c = if x % 2 == 0 { 10 * k as u16 + (lx / 2) as u16 } else { 100 + (y / 2) as u16 };
            assert_eq!(texel(x, y), yv << 8 | c, "texel ({x}, {y})");
        }
    }
}

