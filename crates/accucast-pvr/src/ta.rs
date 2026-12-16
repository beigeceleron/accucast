//! Tile Accelerator model: turns the parameter stream the
//! CPU sends to the TA FIFO into what the hardware leaves in VRAM, namely
//! the ISP/TSP parameter records (at `TA_ISP_BASE`) and the object pointer
//! blocks (from `TA_OL_BASE`). The region array is not the TA's job; the
//! CPU writes it from the OPB layout formulas of the manual (section 3.7.3.4).
//!
//! What is modelled (and checked against hardware fixtures by
//! `accucast-hil`'s `tareplay` example):
//! - control parameters: end of list, user tile clip;
//! - polygon global parameters (packed colour; floating-point and intensity colour,
//!   converted to packed; two volumes, floating colour with them taken as intensity mode
//!   2; the face colours kept as the console keeps them, [`Ta::face`]; a polygon without
//!   texture stores its texture control words as 0: `hil/tests/ta_features`), sprites
//!   and modifier volumes; vertex parameters, strip partitioning by `Strip_Len`,
//!   odd-triangle reordering in one-triangle partitions;
//! - tile division by truncated bounding box, global and user tile clip;
//! - object pointer blocks: initial layout, linking of additional blocks
//!   from `TA_NEXT_OPB`, end-of-list markers, triangle-array merging;
//! - running out of object list memory at `TA_OL_LIMIT` (pvr_suite's
//!   `opb_overflow`, on the console, and the manual's section 3.7.3.4.3): a
//!   tile whose block is full when no block is left still gets its link, to
//!   `TA_NEXT_OPB`, which stays at the limit; its later entries are dropped,
//!   and the list's end word is written at the limit. Only a limit on a block
//!   boundary has been seen, so "no block left" is taken as "the block would
//!   end past the limit";
//! - `ISTERR` bit 3, which is not that failure but a comparison the TA keeps
//!   making (`ta_limits`, on the console): `TA_OL_LIMIT` below `TA_NEXT_OPB`
//!   plus a block plus 32 bytes, so it comes one block before any is refused.
//!   It fires once per list init: at the init, at a limit write, or as
//!   `TA_NEXT_OPB` moves. The block is the opaque list's with no list open
//!   (8 words when that list is off) and is taken to be the open list's
//!   otherwise (not measured). On the console a limit write shows in
//!   `ISTERR` only after a register access or two; here at once.
//!
//! - `TA_ALLOC_CTRL.OPB_Mode` 1 (HOLLY2 bit 20): additional blocks are taken
//!   downwards, each ending at `TA_NEXT_OPB`, and refused below `TA_OL_LIMIT`.
//!   Jet Grind Radio runs this way (`TA_NEXT_OPB_INIT` = `TA_OL_BASE`, the limit
//!   1.3 MB lower, just above its parameters); taken as the mirror of the
//!   ascending mode, not yet measured on the console.
//!
//! - running out of parameter memory at `TA_ISP_LIMIT` (`hil/tests/isp_overflow`, on
//!   the console): a record is stored a word at a time while the word's address is at
//!   most the limit, so the record that crosses it is cut short there, yet still gets
//!   its object pointers; `TA_ISP_CURRENT` then holds at the limit, and every later
//!   record is dropped whole (no parameters, no object pointers). `ISTERR` bit 2
//!   once, at the record cut short; the render after it goes as usual.
//!
//! - the binner's time ([`Job`]): with times ([`Ta::feed_at`]) an object is registered
//!   in its tiles one after another while the front end goes on, and a user clip change
//!   reaches the tiles not yet registered (`hil/tests/ta_clip_time`). Without
//!   ([`Ta::feed`]) every object is registered at once.
//!
//! - lists after their End Of List (`hil/tests/ta_features`): opened again, a list starts
//!   its tiles afresh, each tile's block worked out at its first entry of the pass from
//!   the object list registers of then ([`Cursor`], [`Ta::set_layout`]), with or without
//!   `TA_LIST_CONT`; an End Of List with no list open ends the opaque list.
//!
//! - Object List Set ([`Ta::object_list_set`]); an Object List Set or a User Tile Clip
//!   in the middle of a strip as an illegal parameter (`ISTERR` bit 4, [`Ta::illegal`]);
//! - object list words held back until the End Of List or too many ([`HOLD`]).
//!
//! - what the TA takes of its input after a reserved parameter type or an illegal parameter
//!   ([`Input`]), strips of fewer than three vertices, lists whose blocks are off.
//!
//! Left unmodelled on purpose (docs/ta-model.md, "The TA's input, step by step"): what a vertex with no header
//! (after `SOFTRESET` or `TA_LIST_CONT`) is stored as; the race that decides whether a set
//! or a user clip in the middle of a strip is an illegal parameter. The console's chip is HOLLY2, so the
//! manual's HOLLY1 OPB mode does not apply; Sort-DMA is not the TA's but the system's.
//! The YUV converter is not the TA's here but the system's (`system::Yuv`).

use accucast_core::vram::{map32, Vram, VRAM_SIZE};

pub const LIST_OP: usize = 0;
pub const LIST_OP_MOD: usize = 1;
pub const LIST_TR: usize = 2;
pub const LIST_TR_MOD: usize = 3;
pub const LIST_PT: usize = 4;

/// Register state the TA reads when a list is initialised.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct TaConfig {
    /// Where ISP/TSP parameters go (32-bit path byte address).
    pub isp_base: u32,
    pub isp_limit: u32,
    pub ol_base: u32,
    pub ol_limit: u32,
    /// First address available for additional OPBs.
    pub next_opb_init: u32,
    /// Global tile clip, lower right corner (the upper left is (0, 0)).
    pub tile_x_max: u32,
    pub tile_y_max: u32,
    /// OPB size in 32-bit words per list type; 0 = list not allocated.
    pub opb_words: [u32; 5],
    /// `TA_ALLOC_CTRL` bit 20 (`OPB_Mode`, HOLLY2): additional OPBs are taken in
    /// the direction of decreasing addresses, each ending where `TA_NEXT_OPB`
    /// points, and the free space ends at `TA_OL_LIMIT` below it.
    pub opb_down: bool,
    /// The base object list entries are word offsets from. The CORE adds
    /// `PARAM_BASE` to them; the TA writes them relative to `TA_ISP_BASE`
    /// rounded down to 1 MB (`PARAM_BASE`'s granularity), see `System::list_init`.
    pub param_base: u32,
}

impl TaConfig {
    /// Decode `TA_GLOB_TILE_CLIP` and `TA_ALLOC_CTRL`.
    pub fn with_regs(mut self, glob_tile_clip: u32, alloc_ctrl: u32) -> Self {
        self.tile_x_max = glob_tile_clip & 0x3F;
        self.tile_y_max = (glob_tile_clip >> 16) & 0xF;
        let size = |code: u32| match code & 3 {
            0 => 0,
            1 => 8,
            2 => 16,
            _ => 32,
        };
        // O_OPB 1:0, OM_OPB 5:4, T_OPB 9:8, TM_OPB 13:12, PT_OPB 17:16.
        self.opb_words = [
            size(alloc_ctrl),
            size(alloc_ctrl >> 4),
            size(alloc_ctrl >> 8),
            size(alloc_ctrl >> 12),
            size(alloc_ctrl >> 16),
        ];
        self.opb_down = alloc_ctrl & (1 << 20) != 0;
        self
    }

    pub fn tiles(&self) -> u32 {
        (self.tile_x_max + 1) * (self.tile_y_max + 1)
    }
}

/// How a user tile clip rectangle applies.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
enum UserClip {
    #[default]
    Off,
    Inside,
    Outside,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Rect {
    /// The box around both.
    fn union(self, o: Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
}

/// Global parameter state kept between vertex parameters.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Poly,
    Sprite,
    Modvol,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
struct Header {
    kind: Kind,
    /// Sprite base and offset colour (packed), stored in the third vertex.
    sprite_colours: [u32; 2],
    #[allow(dead_code)]
    pcw: u32,
    /// Words stored in front of the vertices: the first `nwords` of these (3, or 5
    /// with two volumes; 0 before the first header).
    words: [u32; 5],
    nwords: u32,
    texture: bool,
    offset: bool,
    uv16: bool,
    volume: bool,
    shadow: bool,
    col_type: u32,
    /// The face colours ([`Ta::face`]) as channels (`channel`), which is all a vertex's
    /// intensity needs of them: converted once per header, not per vertex.
    face_ch: [[u32; 4]; 2],
    skip: u32,
}

/// What an object is registered as in each tile of its box ([`Job`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
enum JobKind {
    /// A triangle-array entry (also sprites and modifier volume triangles), merged into
    /// the tile's previous one where it continues it. `slow`: a sprite or a modifier
    /// volume triangle, [`BIN_SLOW`] a tile. `extra`: [`STORE_WORD`]'s words.
    Array { entry: u32, rec_words: u32, slow: bool, extra: u32 },
    /// A strip partition: each triangle's box (those whose bit is in `on`, the first
    /// 0x20), the entry's other bits, and the words of its stored record ([`PARAM_WRITE`]).
    Strip { rects: [Rect; 6], on: u32, bits: u32, rec_words: u32 },
    /// An Object List Set: `entry` as it is in each tile, never merged; the box's tiles
    /// past the global clip too ([`Ta::object_list_set`]).
    Set { entry: u32 },
}

/// What registering an object in a tile did to its entries ([`Ta::bin_tile`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// A new entry (or none: the tile is clipped away).
    New,
    /// Merged into the tile's last array entry.
    Merged,
    /// Merged, and that entry now holds its 16 triangles ([`ENTRY_FULL`]).
    Filled,
    /// A new entry after a full one it would have continued ([`ENTRY_NEXT`]).
    AfterFull,
}

/// An object to register in the tiles of `r`, one tile after another in row-major
/// order. The TA's front end goes on with the parameters after it meanwhile
/// (`hil/tests/ta_clip_time`): the user clip a tile is registered under is the one in
/// force when its turn comes.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
struct Job {
    list: usize,
    r: Rect,
    kind: JobKind,
    /// The next tile.
    x: u32,
    y: u32,
    /// Tiles registered so far (each of the box counts, clipped or not).
    done: u32,
    /// The earliest the binner may start it (1/20 cycles), and when the next tile's turn
    /// comes once started.
    ready: u64,
    time: Option<u64>,
    /// Words the front end took for it (its vertices and the parameters before them since
    /// the object before), which count against [`AHEAD_WORDS`] until the binner starts it.
    words: usize,
    /// Objects handed to the binner since the list init, this one included.
    id: u32,
}

/// The binner's time in 1/20 CPU cycles, as `hil/tests/ta_clip_time` measured it with
/// the display off: an array entry 2 cycles a tile (4 where it merges into the tile's
/// last entry); a strip partition 2 cycles for its first `STRIP_FAST` tiles, then 3.15 on
/// average, pausing every 32 tiles (the writes of its entries, in batches and by their
/// SDRAM rows: [`OL_ROW`]). A clipped tile costs as much.
const BIN_ARRAY: u64 = 40;
const BIN_MERGE: u64 = 80;
/// A sprite's or a modifier volume triangle's tile: a new entry 4 cycles, merged into the
/// tile's last 3.8 (`hil/tests/ta_list_time`, the display on or off).
const BIN_SLOW: u64 = 80;
const BIN_SLOW_MERGE: u64 = 76;
/// What an array object's tile costs more (1/20 cycles) where it fills the tile's last entry
/// (its 16th triangle), and where it starts a new one after a full one that it would have
/// continued. `hil/tests/ta_list_time`: 16 full-screen sprites or modifier volume triangles
/// take the console's time to their list's end, but its CPU's stores of them end ~420
/// cycles sooner than the model's did (the 16th's 300 tiles come after them), and sprites
/// 17-64 take 40 cycles more each than the first 16; full-screen single triangles 4.2 a
/// tile over 64 (`ta_small_phase`: and those in one tile row, sprites and modifier volume
/// triangles in one column).
const ENTRY_FULL: u64 = 40;
const ENTRY_NEXT: u64 = 60;
/// A strip partition's tile: the binner's own pace for its first `STRIP_FAST` tiles
/// (`ta_clip_time`); past them it goes as the writes of its entries do ([`OL_ROW`]).
const BIN_STRIP_FAST: u64 = 40;
const STRIP_FAST: u32 = 44;
/// What linking a tile's next object list block costs the binner (1/20 cycles), when an
/// array object's entry finds the tile's block full (a strip's link is a write like its
/// entry's, [`OL_ROW`]): `hil/tests/ta_list_time`'s full-screen quads (16-word
/// blocks: 15 entries and the link) take the same time from the CPU's last store to the
/// list's end as the model over 64 of them, but about 1,000 cycles more over 16, whose
/// 16th quad links a block in all 300 tiles after the stores are done: 3.5 cycles a tile.
/// It is what had the stores of 16 full-screen quads 3-5% long.
const BLOCK_LINK: u64 = 70;
/// A triangle-array entry's 2 a tile is for a tile that holds no entry yet (`ta_clip_time`
/// bins one object after the list init) or whose last is the object before's (pvr_suite's
/// `user_clip`, a triangle after a full-screen quad); in a tile whose entries are all older
/// it is 4, as merged (`hil/tests/ta_list_time`: single triangles by turns in two tile
/// rows, 147 cycles each with [`ARRAY_MOVE`]). Strips keep their rates.
/// From the binner being free and the front end done with an object's last vertex to
/// its first tile (cycles); and from the front end done with a user clip or header to
/// the binner seeing the change. The front end goes on while the binner works, within
/// the limits of [`Ta::fe_room`].
pub const BIN_START: u64 = 22;
/// What an array object (a triangle, a sprite, a modifier volume triangle) costs the
/// binner more when its first tile holds entries, none of them the object before's
/// (cycles): `hil/tests/ta_list_time`'s single triangles by turns in tile rows 7 and 9,
/// 147 cycles each against 105 in the one row, the display on or off; sprites and modifier
/// volume triangles each in another row than the last, about 160 against 110. With the
/// display on, the display's bursts hold it as they do strips' tiles, and an array object
/// starts only once the write queue has written its parameters before ([`PARAM_WRITE`]):
/// `hil/tests/ta_small_phase`, started at every 6th line, 64 sprites in one tile column 13%
/// slower on the picture's lines, triangles by turns in two rows 14%, one-tile-high
/// modifier volumes each in a new row 10%, sprites in half a row 8%, modifier volume
/// triangles in it 2%; full-screen sprites and triangles under 1%.
const ARRAY_MOVE: u64 = 44;
/// What the binner takes at a single triangle's start for each word of its stored
/// parameters beyond a header of 3 words and vertices of 4 (x, y, z, a packed colour),
/// held by the display's bursts (1/20 cycles); a strip's are in its record's write
/// ([`PARAM_WRITE`]). First measured on strips, which until 2026-12-14 paid it so:
/// `hil/tests/ta_list_time`, full-screen quads, k = 64:
/// over those of 32-byte vertices (19 words stored), untextured two-volume quads (25)
/// take 17 cycles more each, textured float-colour quads (64-byte vertices, 27) 52, and
/// textured two-volume quads (64-byte, 41) 93: about 1 a word of the CPU's beyond 32
/// bytes a vertex (the front end, [`AHEAD_WORDS`]) and 3 a stored word; 2 fits the k = 16
/// times too. Only the words beyond the plain format's count: `ta_clip_time`'s strips of
/// six triangles (35 words stored) reach their first tile as quads (19) do.
const STORE_WORD: u64 = 40;
/// What an object's stored record (a strip partition's, a single triangle's, a sprite's, a
/// modifier volume triangle's) costs the write queue ([`WRITE_QUEUE`]): `PARAM_WRITE` and
/// `PARAM_WORD` a stored word (1/20 cycles); the binner starts an array object once the
/// queue has written what came before, a strip partition at once.
/// `hil/tests/ta_array_hold`: 64 objects each in the same n tiles, with the
/// display on, take longer by what their parameters store, not by n: to their list's end
/// single triangles about 90 cycles, modifier volume triangles (12 words) 240, sprites
/// (19) 410, textured sprites (23) 710 and their CPU's stores 300 (the queue backs up into
/// the FIFO), all however many tiles each covers while the binner keeps up with the CPU;
/// where it does not, the bigger the objects the less they are held (sprites of 14, 17,
/// 20 tiles 695, 658, 514 cycles; modifier volume triangles 512, 456, 339), as when the
/// display holds the queue the binner has its own tiles to go on with.
/// `hil/tests/ta_strip_cost` (strips of 3-16 vertices over 1-4 tiles, Strip_Len 1-6, by one
/// CH2-DMA, the display off): a strip costs the console about the writes of its parts'
/// records, 20 and 2 a word each (with Strip_Len 2 an untextured part of two triangles 58,
/// a textured 32-byte one 74; with Strip_Len 6, 90), and its tiles hardly anything; the
/// model with a strip's start and end costs instead was 46% off over the probe (now 11%),
/// and 10% quick to 29% slow over Dead or Alive 2's frames (`hil/tests/ta_game_replay`'s
/// TA-bound replay; now its fights within 3%).
const PARAM_WRITE: u64 = 400;
const PARAM_WORD: u64 = 40;
/// What an array object costs the binner more (1/20 cycles) for each tile row past its
/// first: `hil/tests/ta_array_hold`, the display off, objects one tile wide down 15 rows
/// take about a cycle more each than the model's rate a tile gives them over those in 14
/// tiles of one row (sprites 81 cycles each against 77, modifier volume triangles 80
/// against 76).
const ARRAY_ROW: u64 = 2;
/// Words the front end takes ahead of the binner ([`Ta::fe_room`]): four lines.
pub const AHEAD_WORDS: usize = 32;
pub const CLIP_TAKES: u64 = 0;
/// The display fetches the framebuffer in bursts, and a burst holds the TA's writes to
/// video memory (the write queue, [`WRITE_QUEUE`]: strips' tiles, objects' parameters;
/// an End Of List's write-out) while it runs; the binner's own work on array objects'
/// tiles (single triangles, sprites, modifier volume triangles) goes on through them
/// ([`PARAM_WRITE`], [`ARRAY_MOVE`]).
/// `hil/tests/ta_strip_phase`, VGA: uncached CPU reads of texture memory from line 100 on
/// are held now and then, on a grid of [`BURST_EVERY`] cycles (from a place fixed in each
/// field, not in each line: 7.52 a line), only between [`BURST_FROM`] and [`BURST_TO`]
/// cycles into a picture line (none in the blanking), so 5 or 6 a line by where the grid
/// falls (6 every ~58 lines: the line sweep's strips started there are slowed less); an
/// empty list's End Of List (20 x 15 tiles, 1,142 cycles) sent every 40 cycles across two
/// lines takes 1,142, ~1,300 or ~1,480 by how many bursts come while it runs, held
/// [`BURST_HOLD`] by each (the rest of one already running). Strips lose 16% over a line.
/// Cycles of a VGA line; other modes scaled by their line's length.
pub const BURST_EVERY: f64 = 843.36;
pub const BURST_FROM: f64 = 1150.0;
pub const BURST_TO: f64 = 5800.0;
pub const BURST_HOLD: u64 = 165;
/// Where the grid is at the start of a field's line 0 (cycles).
pub const BURST_PHASE: f64 = 780.0;
/// What the writes of a strip's tile entries cost (1/20 cycles), by where in video memory
/// they go. Video memory is SDRAM: on the 32-bit path a pair of chips holds 4 MB in two
/// banks of 2 MB, each with one row of 1 KB open at a time. `hil/tests/ta_ol_addr` (strips
/// of four vertices over 1, 2 or 4 tiles of a row, the registers set by the probe, the
/// display off):
///
/// - Where the object lists are in another bank than the parameters (lists at 2 MB or
///   4 MB with the parameters at 0, or the other way round), a strip costs the console 57
///   cycles whatever its tiles and wherever they are: the entries' writes go beside the
///   parameters'.
/// - In the same bank (KallistiOS's layout with a vertex buffer of 512 KB, and Sega's
///   library's in Dead or Alive 2, Crazy Taxi and Jet Grind Radio) the entries are written
///   in batches of about `OL_BATCH`, between the parameters' writes: `OL_ENTRY` an entry
///   and `OL_ROW` for each SDRAM row the batch has entries in (the first costs nothing
///   where the batch before ended in it and no parameters were written between). Strips
///   in turn in n tile rows cost 0.6 cycles an entry more for each row beyond the first,
///   whether the rows are next to each other or 14 apart, up to 18 a strip more with all
///   its entries in rows of their own; with 8-word blocks (two tile rows to a SDRAM row)
///   as many tile rows cost as half of them do with 16; with 32-word blocks the same as 16.
///
/// `hil/tests/ta_box_cost` (boxes of 1 to 300 tiles): strips all in the same tiles cost
/// 57 + 2 a tile + 18 a SDRAM row (their tiles' blocks, linked in the same order, lie
/// side by side: a row of 16 tiles one SDRAM row); strips each a tile on from the last up
/// to twice that (8 x 8 tiles: 507 cycles against 289), their newly linked blocks lying a
/// column at a time, so that a tile row's entries go to as many SDRAM rows as it has
/// tiles. A Python model of these rules is within 1.5% (RMS) of the console over both
/// probes' 477 cases; a tile's flat 3.15 cycles (the model before, from full-screen quads
/// all in the same place) was up to 50% short. A block's link is one more such write, in
/// the full block's row.
const OL_ENTRY: u64 = 40;
const OL_ROW: u64 = 360;
const OL_BATCH: u32 = 30;
/// What a strip partition's stored record costs the write queue before its words
/// ([`PARAM_WORD`] each; 1/20 cycles): 18 cycles, against [`PARAM_WRITE`]'s 20 for an array
/// object (`ta_ol_addr`: 57 cycles a strip of four untextured vertices, 19 words, with the
/// lists in another bank; `ta_list_time`'s runs of one-tile-high quads). The front end
/// waits with a part that waits for the write queue ([`Ta::fe_room`]): a strip's time is
/// its records' and its entries' writes one after the other wherever those take longer
/// than its vertices (`ta_strip_cost`: each further part of two triangles 58 cycles with
/// Strip_Len 2, an untextured strip of 16 vertices with Strip_Len 6 292).
const PART_WRITE: u64 = 360;
/// A strip's tile entries go to video memory through a write queue of this many: the
/// binner registers a tile at its own pace (the rates above, `ta_clip_time`'s with the
/// display off) and waits only when the queue is full; the queue writes each as
/// [`OL_ROW`] has it, and the objects' records ([`PARAM_WRITE`]) between
/// them; the display's bursts hold its writes, not the binner; an
/// End Of List writes its tiles once it is done. On the console a burst near the end of one
/// full-screen quad does not delay its tiles (`ta_clip_time`, display on and off alike:
/// the 13 cases the bursts held in the model are right with it); one-tile-high quads in
/// one row lose 1% with the display on, not the 8% of a model that held the binner
/// (`ta_list_time`, `ta_dma_time`: the queue is idle half the time and catches up); runs
/// of full-screen quads, whose queue never catches up, still lose the bursts' 16%
/// (`ta_strip_phase`). 56 fits best of 48, 56, 64, 96 and 128 (48 left one burst near a
/// quad's end in `ta_clip_time` a little held).
const WRITE_QUEUE: usize = 56;

fn write_queue() -> Vec<u64> {
    vec![0; WRITE_QUEUE]
}


/// The object list writes (entries and links) the TA holds back before they reach video
/// memory: `hil/tests/ta_features`, with no End Of List, has none of 1 to 30 entries in
/// distinct tiles written 300 us after the last, nor 9 in one tile (a link among them),
/// nor 20 triangles' entries; with more the oldest are written, about 16 kept (31: 15
/// written; past 32 it varies by a few between runs, which the model does not). The End
/// Of List writes them all; a list init drops them (the next case's dumps show none).
const HOLD: usize = 31;
const HOLD_WRITE: usize = 15;

/// Words a stored polygon vertex has at most: x, y, z and four per volume.
const VERTEX_WORDS: usize = 11;

/// A tile's place in its list's object lists. A tile has no block until its first entry
/// of the list's pass: then its first block is worked out from the registers of then
/// (`TA_OL_BASE`, `TA_GLOB_TILE_CLIP`, `TA_ALLOC_CTRL`), and it stays there for the pass
/// (`hil/tests/ta_features`, `lc_move_mid`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
struct Cursor {
    /// The tile has had an entry this pass: `slot` and `last` hold.
    started: bool,
    /// Address of the next free slot of the current block.
    slot: u32,
    /// Address of the last slot of the current block (reserved for a link).
    last: u32,
    /// The tile ran out of object list memory: its entries are dropped.
    out: bool,
    /// The last object the binner registered in the tile since the list init (its
    /// [`Job::id`]; 0: none).
    last_job: u32,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Ta {
    pub cfg: TaConfig,
    /// Next free address for ISP/TSP parameters (`TA_ISP_CURRENT`).
    pub isp_cur: u32,
    /// Next additional OPB (`TA_NEXT_OPB`).
    pub next_opb: u32,
    cur: [Vec<Cursor>; 5],
    list: Option<usize>,
    hdr: Header,
    strip_len: u32,
    user: UserClip,
    user_rect: Rect,
    /// The open strip's vertices as stored (`store_vertex`), one after the other: all
    /// of one header's have the same number of words. The buffer is kept between strips.
    verts: Vec<u32>,
    /// The tile column and row of each of those vertices (`tile_of`).
    vert_tiles: Vec<[i32; 2]>,
    /// The tile box around the triangles of the modifier volume being sent (those on
    /// the screen), until the volume's last one.
    vol: Option<Rect>,
    /// Parameter words received since the last parameter boundary.
    pending: Vec<u32>,
    /// Count of parameters the model ignored (unsupported or malformed).
    pub ignored: u32,
    /// Lists whose End Of List parameter arrived, in order; the caller drains it to raise interrupts.
    pub list_done: Vec<usize>,
    /// `ISTERR` bits to raise; the caller drains it.
    pub errors: u32,
    /// `ISTERR` bit 3 was raised since the list init.
    ol_warned: bool,
    /// The record being stored ran past `TA_ISP_LIMIT` ([`Ta::store`]).
    clamped: bool,
    /// Tiles visited registering objects (each tile of an object's box) and closing lists
    /// (each tile of the tile area): what the TA's time goes by (`crate::system`).
    pub visits: u64,
    /// Objects being or to be registered, in order ([`Job`]).
    jobs: std::collections::VecDeque<Job>,
    /// When the binner is done with the jobs it has finished (1/20 cycles).
    bin_free: u64,
    /// The time of the parameter being taken (cycles; `None`: no time, all at once).
    now: Option<u64>,
    /// What [`Ta::bursts`] was worked out from (the display's registers), and until when
    /// it goes (set by `crate::system` from the SPG).
    #[serde(default)]
    pub reads_key: ([u32; 5], u64),
    /// The registers `bursts` follows are to be looked at again (a list init).
    #[serde(default)]
    pub reads_check: bool,
    /// The cycles the display's fetch bursts start at, in order ([`BURST_HOLD`]).
    #[serde(default)]
    pub bursts: Vec<u64>,
    /// Words the front end has taken since it last finished an object ([`Ta::fe_room`]).
    ahead: usize,
    /// Objects handed to the binner since the list init ([`Job::id`]).
    job_ids: u32,
    /// Object list blocks linked since the list init ([`BLOCK_LINK`]).
    #[serde(default)]
    links: u64,
    /// When each of the write queue's last [`WRITE_QUEUE`] tile entries is written (1/20
    /// cycles), by [`Ta::wq_n`] modulo [`WRITE_QUEUE`]; and when it is done with all it
    /// has been given.
    #[serde(default = "write_queue")]
    wq: Vec<u64>,
    #[serde(default)]
    wq_n: u32,
    /// The binner's last object was a strip ([`Ta::last_was_strip`]).
    #[serde(default)]
    last_strip: bool,
    #[serde(default)]
    wq_last: u64,
    /// The object lists' writes where they are in another SDRAM bank than the
    /// parameters': when they are done ([`OL_ROW`]).
    #[serde(default)]
    wq_ol: u64,
    /// The strips' tile entries of the batch being written ([`OL_BATCH`]): how many, the
    /// SDRAM rows they are in, the row the batch before ended in (`u32::MAX`: none, or
    /// parameters were written since), and whether this batch's first row was that one.
    #[serde(default)]
    ol_n: u32,
    #[serde(default)]
    ol_rows: Vec<u32>,
    #[serde(default = "no_row")]
    ol_carry: u32,
    #[serde(default)]
    ol_first_free: bool,
    /// Triangles of the open strip whose parts are stored and with the binner already.
    #[serde(default)]
    strip_done: usize,
    /// A strip's part went to the binner since the front end last asked for room
    /// ([`Ta::fe_room`]), and its [`Job::id`].
    #[serde(default)]
    part_waiting: bool,
    #[serde(default)]
    part_id: u32,
    /// The job the binner started last, and when the write queue was to be done with all
    /// it had before that job's parameters (1/20 cycles).
    #[serde(default)]
    started_id: u32,
    #[serde(default)]
    started_before: u64,
    /// The two face colours of intensity mode (ARGB floats), as an intensity mode 1 header
    /// sets them: the first for one volume's base colour, the second for its offset colour;
    /// with two volumes, each volume's for its base and offset. Mode 2 headers use them as
    /// they are, whatever headers came between; they outlive `TA_LIST_INIT` and `SOFTRESET`
    /// (`hil/tests/ta_features`, `tv_float_v8`), which `crate::system` sees to.
    #[serde(default)]
    pub face: [[f32; 4]; 2],
    /// The object list writes held back ([`HOLD`]): address and word, oldest first.
    #[serde(default)]
    held: std::collections::VecDeque<(u32, u32)>,
    /// What the TA still takes until the next list init (`hil/tests/ta_features`, `st_*`).
    #[serde(default)]
    input: Input,
    /// The strip's end was found short from the first half of its last vertex
    /// ([`Ta::vertex_half`]): its error is raised.
    #[serde(default)]
    short_seen: bool,
}

/// What the TA takes of its input ([`Ta::input`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Input {
    /// Everything, as it should.
    #[default]
    All,
    /// After an illegal parameter ([`Ta::illegal`]): End Of Lists only (`st_set_eol`,
    /// `st_v64_for_32`: each one ends the opaque list, a triangle between them is dropped).
    EndsOnly,
    /// After a reserved parameter type (3, 6): nothing, End Of Lists neither
    /// (`st_type3`, `st_type6_after`).
    Nothing,
}

fn no_row() -> u32 {
    u32::MAX
}

/// `ISTERR` bit 2: the parameters reached `TA_ISP_LIMIT`.
pub const ERR_ISP_FULL: u32 = 2;

/// `ISTERR` bit 3: the object list memory ran out (KallistiOS's
/// `ASIC_EVT_PVR_OPB_OUTOFMEM`).
pub const ERR_OL_FULL: u32 = 3;

/// `ISTERR` bit 4: an illegal parameter (KallistiOS's `ASIC_EVT_PVR_TA_INPUT_ERR`): an
/// Object List Set or a User Tile Clip in the middle of a strip (`hil/tests/ta_features`).
pub const ERR_ILLEGAL: u32 = 4;

/// ISP/TSP instruction word bit 21: the TA sets it on a polygon that lands in
/// exactly one tile, whose TSP parameters are then used once (manual: "Cache
/// Bypass ... When the list is generated by the TA, this bit is set
/// automatically"; seen in subpixel, culling, mip_stage on the console).
const CACHE_BYPASS: u32 = 1 << 21;

/// A colour channel from a float, as the TA converts it: `floor(x * 256) - 1`,
/// clamped to 0-255. For floating colour (color_formats: 1.0, 0.5, 0.25, 0.125
/// and values outside 0-1) this agrees with `floor(x * 255)`; the intensity
/// results (below) need the face colour 0.2 to be 50, which only this gives.
/// A probe with float vertex colours like 0.2 or 0.6 would settle it.
///
/// Computed without the library's `floor`: the product is exact (a power of two;
/// past the largest float it is infinite and clamps the same), the cast rounds
/// towards zero, which is the floor from 0 up and clamps to the same 0 below, and
/// it makes a NaN 0.
fn channel(x: f32) -> u32 {
    ((x * 256.0) as i32).clamp(1, 256) as u32 - 1
}

/// Packed ARGB from four floats A, R, G, B.
fn pack_float(c: &[u32]) -> u32 {
    c.iter().fold(0, |acc, &w| acc << 8 | channel(f32::from_bits(w)))
}

/// Intensity mode: the face colour (ARGB floats, here as their channels) scaled by
/// `i`. The colour channels are `(channel(face) * floor(i * 256)) >> 8`, with an
/// intensity of 1.0 as 256 (and a NaN as 0); alpha is the face's own. Fits all 18
/// channel values of color_formats' intensity-mode vertices on the console.
fn intensity(face: [u32; 4], i: f32) -> u32 {
    // floor(clamp(i, 0, 1) * 256) by a cast, as in `channel`.
    let k = ((i * 256.0) as i32).clamp(0, 256) as u32;
    face[1..].iter().fold(face[0], |acc, &c| acc << 8 | (c * k) >> 8)
}

fn f(w: u32) -> f32 {
    f32::from_bits(w)
}

/// The tile column (or row) a vertex's x (or y) is in: the coordinate rounded down,
/// over 32. Rounded down: a vertex at x = -0.5 is left of the screen (op_many: a
/// triangle with x in [-11, -0.5] is not stored on the console).
///
/// The floor is taken from the cast, which rounds towards zero (and makes a NaN 0):
/// one less where that came out above the float. Coordinates beyond the 32-bit range
/// stay at its ends, 2^26 tiles out: off any screen on their side.
fn tile_of(w: u32) -> i32 {
    let x = f(w);
    let t = x as i32;
    ((t as i64 - (t as f32 > x) as i64) >> 5) as i32
}

/// Write `words` to consecutive addresses from `a` on (as `Vram::write32_32` does
/// each); returns the address after them.
///
/// On this path a bank's words are every other word of the memory (`map32`), so a
/// run that stays in its bank is written into the one span from its first word to
/// its last, without working out each word's place. A late write to any of the span
/// lands first: where the word-by-word way would land it only after the first words,
/// or (were it to fit between two of them) not at all yet, it does not reach those
/// words, and what it leaves is the same.
#[inline]
fn write_words(vram: &mut Vram, a: u32, words: &[u32]) -> u32 {
    const BANK: usize = VRAM_SIZE / 2;
    let end = a + 4 * words.len() as u32;
    let first = a & !3;
    if !words.is_empty() && (first as usize & (BANK - 1)) + 4 * words.len() <= BANK {
        let span = vram.at(map32(first) as usize, 8 * words.len() - 4);
        for (to, w) in span.chunks_mut(8).zip(words) {
            to[..4].copy_from_slice(&w.to_le_bytes());
        }
    } else {
        for (i, &w) in words.iter().enumerate() {
            vram.write32_32(a + 4 * i as u32, w);
        }
    }
    end
}

impl Ta {
    pub fn new(cfg: TaConfig) -> Self {
        Self {
            isp_cur: cfg.isp_base,
            clamped: false,
            visits: 0,
            next_opb: cfg.next_opb_init,
            cfg,
            cur: Default::default(),
            list: None,
            hdr: Header::default(),
            strip_len: 6,
            user: UserClip::Off,
            user_rect: Rect::default(),
            verts: Vec::new(),
            vert_tiles: Vec::new(),
            vol: None,
            jobs: Default::default(),
            bin_free: 0,
            now: None,
            reads_key: ([0; 5], 0),
            reads_check: true,
            bursts: Vec::new(),
            ahead: 0,
            job_ids: 0,
            links: 0,
            wq: write_queue(),
            wq_n: 0,
            last_strip: false,
            wq_last: 0,
            wq_ol: 0,
            ol_n: 0,
            ol_rows: Vec::new(),
            ol_carry: u32::MAX,
            ol_first_free: false,
            strip_done: 0,
            part_waiting: false,
            part_id: 0,
            started_id: 0,
            started_before: 0,
            face: [[0.0; 4]; 2],
            held: Default::default(),
            input: Input::All,
            short_seen: false,
            pending: Vec::new(),
            ignored: 0,
            list_done: Vec::new(),
            errors: 0,
            ol_warned: false,
        }
    }

    /// `TA_LIST_INIT`: reset the TA and lay out the initial OPBs. Nothing is
    /// written to VRAM: each block gets its end-of-list word when its list's
    /// End Of List arrives. On the console the object lists of the previous
    /// frame survive a list init: KOS starts a render and then inits the TA on
    /// the same buffer, and `tri_textured` dumped the old lists after such an
    /// init (docs/ta-model.md).
    pub fn list_init(&mut self, _vram: &mut Vram) {
        for c in &mut self.cur {
            c.clear();
        }
        self.held.clear();
        self.input = Input::All;
        self.isp_cur = self.cfg.isp_base;
        self.next_opb = self.cfg.next_opb_init;
        self.ol_warned = false;
        self.list = None;
        self.strip_len = 6;
        self.user = UserClip::Off;
        self.hdr = Header::default();
        self.drop_strip();
        self.vol = None;
        self.jobs.clear();
        self.pending.clear();
        self.ol_n = 0;
        self.ol_rows.clear();
        self.ol_carry = u32::MAX;
        self.ol_first_free = false;
        self.check_ol();
    }

    /// `TA_ISP_LIMIT` written while the TA runs.
    pub fn set_isp_limit(&mut self, limit: u32) {
        self.cfg.isp_limit = limit;
    }

    /// Whether the parameters have reached `TA_ISP_LIMIT`: a record starting here is
    /// dropped.
    fn isp_full(&self) -> bool {
        self.isp_cur >= self.cfg.isp_limit
    }

    /// Store `words` of a parameter record at `a`, those whose address is at most
    /// `TA_ISP_LIMIT` (the rest noted in `clamped`); where the next words go.
    fn store(&mut self, vram: &mut Vram, a: u32, words: &[u32]) -> u32 {
        let lim = self.cfg.isp_limit as u64;
        if words.is_empty() || a as u64 + 4 * (words.len() as u64 - 1) <= lim {
            return write_words(vram, a, words);
        }
        for (i, &w) in words.iter().enumerate() {
            let at = a as u64 + 4 * i as u64;
            if at > lim {
                break;
            }
            vram.write32_32(at as u32, w);
        }
        self.clamped = true;
        a.wrapping_add(4 * words.len() as u32)
    }

    /// The record stored ends at `end`: `TA_ISP_CURRENT` there, or at the limit (and
    /// `ISTERR` bit 2) when it was cut short.
    fn end_record(&mut self, end: u32) {
        if std::mem::take(&mut self.clamped) {
            self.isp_cur = self.cfg.isp_limit;
            self.errors |= 1 << ERR_ISP_FULL;
        } else {
            self.isp_cur = end;
        }
    }

    /// `TA_OL_LIMIT` written while the TA runs.
    pub fn set_ol_limit(&mut self, limit: u32) {
        self.cfg.ol_limit = limit;
        self.check_ol();
    }

    /// Raise `ISTERR` bit 3 if the limit is within a block and 32 bytes of
    /// `TA_NEXT_OPB`, once per list init.
    fn check_ol(&mut self) {
        let words = self.cfg.opb_words[self.list.unwrap_or(LIST_OP)].max(8);
        // Descending (OPB_Mode 1): the mirror of the ascending comparison (not measured).
        let near = if self.cfg.opb_down {
            (self.next_opb as u64) < self.cfg.ol_limit as u64 + words as u64 * 4 + 32
        } else {
            (self.cfg.ol_limit as u64) < self.next_opb as u64 + words as u64 * 4 + 32
        };
        if !self.ol_warned && near {
            self.ol_warned = true;
            self.errors |= 1 << ERR_OL_FULL;
        }
    }

    /// The object lists' registers written (`TA_OL_BASE`, `TA_GLOB_TILE_CLIP`,
    /// `TA_ALLOC_CTRL`): the TA goes by them for each tile's first entry of a pass and for
    /// the End Of List's end words in tiles with none (`hil/tests/ta_features`: a list
    /// opened again after its End Of List starts at the base of then, with or without
    /// `TA_LIST_CONT`). What the TA has been given before is registered first.
    pub fn set_layout(&mut self, vram: &mut Vram, ol_base: u32, glob_tile_clip: u32, alloc_ctrl: u32) {
        self.finish(vram);
        self.cfg.ol_base = ol_base;
        self.cfg = self.cfg.clone().with_regs(glob_tile_clip, alloc_ctrl);
    }

    /// Tile `ti`'s cursor in `list`, given its first block if it has none yet.
    fn start(&mut self, list: usize, ti: usize) -> Cursor {
        if ti >= self.cur[list].len() {
            self.cur[list].resize(ti + 1, Cursor::default());
        }
        if !self.cur[list][ti].started {
            let first = self.opb_start(list, ti as u32);
            let words = self.block_words(list);
            let c = &mut self.cur[list][ti];
            (c.started, c.slot, c.last, c.out) = (true, first, first + 4 * words.max(1) - 4, false);
        }
        self.cur[list][ti]
    }

    /// An object list word for `a` ([`HOLD`]): held back, the oldest written once too many
    /// are; a word held for the same address is replaced.
    fn ol_put(&mut self, vram: &mut Vram, a: u32, w: u32) {
        if let Some(h) = self.held.iter_mut().rev().find(|h| h.0 == a) {
            h.1 = w;
            return;
        }
        self.held.push_back((a, w));
        if self.held.len() >= HOLD {
            for (a, w) in self.held.drain(..HOLD_WRITE) {
                vram.write32_32(a, w);
            }
        }
    }

    /// The object list word at `a`, as the TA has it (held back or in video memory).
    fn ol_get(&self, vram: &Vram, a: u32) -> u32 {
        self.held.iter().rev().find(|h| h.0 == a).map_or_else(|| vram.read32_32(a), |h| h.1)
    }

    /// Write out the object list words held back.
    fn ol_flush(&mut self, vram: &mut Vram) {
        for (a, w) in self.held.drain(..) {
            vram.write32_32(a, w);
        }
    }

    /// The words of list `l`'s blocks. A list whose blocks are off (`TA_ALLOC_CTRL` 0) takes
    /// parameters all the same, in blocks of 8 words where its blocks would start, over the
    /// next list's (`hil/tests/ta_features`, `off_*`: with the opaque list off, a triangle's
    /// and a set's entries and the end words are 32 bytes a tile from `TA_OL_BASE`; the list
    /// after it had blocks of 8, so its own size is not told apart).
    fn block_words(&self, l: usize) -> u32 {
        match self.cfg.opb_words[l] {
            0 => 8,
            w => w,
        }
    }

    /// Byte address of the first initial OPB of list `l` (what the region
    /// array points at for the tile at row-major index `t`).
    pub fn opb_start(&self, l: usize, t: u32) -> u32 {
        let tiles = self.cfg.tiles();
        let before: u32 = self.cfg.opb_words[..l].iter().sum();
        self.cfg.ol_base + 4 * (before * tiles + self.block_words(l) * t)
    }

    /// Whether the polygons' vertices are textured (the header in hand).
    pub fn textured(&self) -> bool {
        self.hdr.texture
    }

    /// Whether the vertices in hand are a polygon's (not a sprite's or a modifier volume's).
    pub fn polygon(&self) -> bool {
        matches!(self.hdr.kind, Kind::Poly)
    }

    /// Words in the next parameter, given its first word. Vertex parameters
    /// need the header state: 64 bytes for sprites, modifier volumes,
    /// textured floating-colour polygons and textured two-volume polygons.
    pub fn param_words(&self, w0: u32) -> usize {
        match w0 >> 29 {
            4 | 5 => {
                let col = (w0 >> 4) & 3;
                let off = w0 & 4 != 0;
                let vol = w0 & 0x40 != 0;
                let list = (w0 >> 24) & 7;
                if w0 >> 29 == 4
                    && col == 2
                    && (off || vol)
                    && list != 1
                    && list != 3
                    && self.list != Some(1)
                    && self.list != Some(3)
                {
                    16
                } else {
                    8
                }
            }
            7 => match self.hdr.kind {
                Kind::Modvol | Kind::Sprite => 16,
                Kind::Poly if self.hdr.texture && (self.hdr.col_type == 1 || self.hdr.volume) => 16,
                Kind::Poly => 8,
            },
            _ => 8,
        }
    }

    /// Feed raw parameter words (any number of complete parameters).
    pub fn feed(&mut self, vram: &mut Vram, words: &[u32]) {
        self.now = None;
        let mut i = 0;
        while i < words.len() {
            let n = self.param_words(words[i]);
            if i + n > words.len() {
                break;
            }
            self.param(vram, &words[i..i + n]);
            self.finish(vram);
            i += n;
        }
    }

    /// The front end starts on these parameters at cycle `t`: what they register is
    /// registered as the binner gets to it ([`Job`]), the rest at once.
    pub fn feed_at(&mut self, vram: &mut Vram, words: &[u32], t: u64) {
        self.now = Some(t);
        let mut i = 0;
        while i < words.len() {
            let n = self.param_words(words[i]);
            if i + n > words.len() {
                break;
            }
            self.param(vram, &words[i..i + n]);
            i += n;
        }
    }

    /// Register the tiles whose turn comes before cycle `t`.
    pub fn bin_to(&mut self, vram: &mut Vram, t: u64) {
        self.bin_until(vram, t * 20);
    }

    /// The first 32 bytes of a 64-byte parameter are in, starting `w0`: a polygon vertex
    /// that ends a strip of fewer than three vertices is an illegal parameter then, not once
    /// the rest comes (`hil/tests/ta_features`, `st_v32_for_64`, `tv_float_tex_v8`).
    pub fn vertex_half(&mut self, w0: u32) {
        let poly = self.hdr.kind == Kind::Poly && self.hdr.nwords != 0 && self.list.is_some();
        if poly && self.input == Input::All && w0 >> 29 == 7 && w0 & 1 << 28 != 0 && self.vert_tiles.len() < 2 && !self.short_seen {
            self.short_seen = true;
            self.errors |= 1 << ERR_ILLEGAL;
        }
    }

    /// Register all that is waiting.
    pub fn finish(&mut self, vram: &mut Vram) {
        self.bin_until(vram, u64::MAX);
    }

    /// Whether the last object handed to the binner is a strip: an End Of List's start
    /// goes on while the binner finishes one (`crate::system`'s `TaClock::END`).
    pub fn last_was_strip(&self) -> bool {
        self.jobs.back().map_or(self.last_strip, |j| matches!(j.kind, JobKind::Strip { .. }))
    }

    /// When the binner is done with all it has been given, in cycles (rounded up).
    pub fn bin_done_at(&mut self, vram: &mut Vram) -> u64 {
        self.finish(vram);
        self.bin_free.max(self.wq_last).max(self.wq_ol).div_ceil(20)
    }

    /// Register the tiles whose turn comes before `until` (1/20 cycles).
    fn bin_until(&mut self, vram: &mut Vram, until: u64) {
        // The usual case while the front end runs ahead: the next tile's turn has not come.
        if self.jobs.front().is_some_and(|j| j.time.is_some_and(|t| t >= until)) {
            return;
        }
        while let Some(job) = self.jobs.pop_front() {
            if let Some(job) = self.run_job(vram, job, until) {
                self.jobs.push_front(job);
                return;
            }
        }
    }

    /// How long `c` of work started at `t` takes with the display's bursts: held
    /// [`BURST_HOLD`] by each that starts while it runs, and the rest of one running at
    /// `t`; all in 1/20 cycles. `at`: an index into [`Ta::bursts`] at or before the first
    /// burst not over by `t`, moved on.
    #[inline]
    pub fn held(&self, at: &mut usize, t: u64, c: u64) -> u64 {
        // (Most work ends before the next burst.)
        match self.bursts.get(*at) {
            Some(&b) if b * 20 >= t + c => c,
            None => c,
            _ => self.held_slow(at, t, c),
        }
    }

    #[inline(never)]
    fn held_slow(&self, at: &mut usize, t: u64, mut c: u64) -> u64 {
        let hold = BURST_HOLD * 20;
        while self.bursts.get(*at).is_some_and(|&b| b * 20 + hold <= t) {
            *at += 1;
        }
        while let Some(&b) = self.bursts.get(*at) {
            let b = b * 20;
            if b <= t {
                c += b + hold - t;
            } else if b < t + c {
                c += hold;
            } else {
                break;
            }
            *at += 1;
        }
        c
    }

    /// The write queue takes `c` of writes at `t` (1/20 cycles), after those before.
    fn write(&mut self, t: u64, c: u64) {
        let w = t.max(self.wq_last);
        self.wq_last = w + self.held(&mut self.burst_index(w / 20), w, c);
    }

    /// Parameters are about to be written: where they share the SDRAM bank of the strips'
    /// tile entries, the entries' open row is lost ([`OL_ROW`]); what that costs now (a
    /// batch under way that began in the row the one before ended in opens it again).
    fn params_between(&mut self) -> u64 {
        let mut c = 0;
        if self.ol_carry != u32::MAX && (self.ol_carry >> 11 ^ self.isp_cur >> 21) & 3 == 0 {
            self.ol_carry = u32::MAX;
        }
        if std::mem::take(&mut self.ol_first_free) && self.ol_rows.first().is_some_and(|r| (r >> 11 ^ self.isp_cur >> 21) & 3 == 0) {
            c = OL_ROW;
        }
        c
    }

    /// A strip's tile entry (or a block's link) is written at `a`: what the write costs
    /// (1/20 cycles; [`OL_ROW`]), and whether it is in another SDRAM bank than the
    /// parameters'.
    fn ol_write(&mut self, a: u32) -> (u64, bool) {
        let row = (a & 0x7F_FFFF) >> 10;
        let other = (a ^ self.isp_cur) >> 21 & 3 != 0;
        if self.ol_n == 0 {
            self.ol_rows.clear();
            self.ol_first_free = false;
        }
        let mut c = OL_ENTRY;
        // (Most entries are in the row of the one before.)
        if self.ol_rows.last() != Some(&row) && !self.ol_rows.contains(&row) {
            if self.ol_rows.is_empty() && self.ol_carry == row {
                self.ol_first_free = true;
            } else {
                c += OL_ROW;
            }
            self.ol_rows.push(row);
        }
        self.ol_n += 1;
        if self.ol_n >= OL_BATCH {
            self.ol_n = 0;
            self.ol_carry = *self.ol_rows.last().unwrap();
            self.ol_first_free = false;
        }
        (c, other)
    }

    /// The index of the first of [`Ta::bursts`] not over by cycle `t`.
    pub fn burst_index(&self, t: u64) -> usize {
        self.bursts.partition_point(|&b| b + BURST_HOLD <= t)
    }

    /// Whether tile `ti` of `list` holds entries, none of them from the object before job
    /// `id` ([`ARRAY_MOVE`]).
    fn stale(&self, list: usize, ti: usize, id: u32) -> bool {
        self.cur[list].get(ti).is_some_and(|c| c.last_job != 0 && c.last_job + 1 < id)
    }

    /// Register the binner's current object to its end; when that is (cycles, rounded up).
    fn finish_front(&mut self, vram: &mut Vram) -> u64 {
        if let Some(job) = self.jobs.pop_front() {
            self.run_job(vram, job, u64::MAX);
        }
        self.bin_free.div_ceil(20)
    }

    /// Register `job`'s tiles whose turn comes before `until`: the job if it is not done.
    fn run_job(&mut self, vram: &mut Vram, mut job: Job, until: u64) -> Option<Job> {
        {
            let across = self.cfg.tile_x_max + 1;
            let mut time = match job.time {
                Some(t) => t,
                None => {
                    let t0 = job.ready.max(self.bin_free);
                    let first = (job.r.y0 * across + job.r.x0) as usize;
                    self.started_id = job.id;
                    self.started_before = self.wq_last;
                    if let JobKind::Strip { rec_words, .. } = job.kind {
                        // The partition's record goes to the write queue
                        // ([`PARAM_WRITE`]); the binner goes on meanwhile.
                        let reopen = self.params_between();
                        self.write(t0, PART_WRITE + PARAM_WORD * rec_words as u64 + reopen);
                        t0 + BIN_START * 20
                    } else {
                        // An array object starts once the write queue has written what
                        // came before, and hands it its parameters ([`PARAM_WRITE`]); the
                        // move to a tile with older entries is held as the write queue's
                        // writes are ([`ARRAY_MOVE`]).
                        let ts = t0.max(self.wq_last);
                        if let JobKind::Array { rec_words, .. } = job.kind {
                            let reopen = self.params_between();
                            self.write(ts, PARAM_WRITE + PARAM_WORD * rec_words as u64 + reopen);
                        }
                        let b = &mut self.burst_index(ts / 20);
                        let mut t = ts + BIN_START * 20;
                        if let JobKind::Array { extra: e @ 1.., .. } = job.kind {
                            t += self.held(b, t, STORE_WORD * e as u64);
                        }
                        if self.stale(job.list, first, job.id) {
                            t += self.held(b, t, ARRAY_MOVE * 20);
                        }
                        t
                    }
                }
            };
            // The display's next burst ([`Ta::held`]) for the write queue.
            let mut wburst = self.burst_index(self.wq_last.max(time) / 20);
            while job.y <= job.r.y1 {
                if time >= until {
                    job.time = Some(time);
                    return Some(job);
                }
                let (x, y) = (job.x, job.y);
                let ti = (y * across + x) as usize;
                // Whose entries the tile holds: none, the object before's, or only older.
                let stale = match self.cur[job.list].get_mut(ti) {
                    Some(c) => {
                        let last = std::mem::replace(&mut c.last_job, job.id);
                        last != 0 && last + 1 < job.id
                    }
                    None => false,
                };
                let links = self.links;
                let slot0 = self.cur[job.list].get(ti).map_or(0, |c| c.slot);
                let entry = self.bin_tile(vram, &job, x, y, ti as u32);
                let strip = matches!(job.kind, JobKind::Strip { .. });
                if self.links != links && !strip {
                    time += BLOCK_LINK;
                }
                let merged = matches!(entry, Entry::Merged | Entry::Filled);
                time += match entry {
                    Entry::Filled => ENTRY_FULL,
                    Entry::AfterFull => ENTRY_NEXT,
                    _ => 0,
                };
                time += match job.kind {
                    JobKind::Array { slow: true, .. } if merged => BIN_SLOW_MERGE,
                    JobKind::Array { slow: true, .. } => BIN_SLOW,
                    JobKind::Array { .. } if merged || stale => BIN_MERGE,
                    JobKind::Array { .. } | JobKind::Set { .. } => BIN_ARRAY,
                    JobKind::Strip { .. } => {
                        // The binner hands the entry to the write queue, waiting for room;
                        // what its write costs goes by where it is ([`OL_ROW`]): the
                        // entry's word, and before it the link in a block that was full.
                        let slot1 = self.cur[job.list].get(ti).map_or(0, |c| c.slot);
                        let (mut write, mut other) = (0, false);
                        if slot1 == slot0 {
                            write = OL_ENTRY;
                        } else {
                            if self.links != links {
                                write += self.ol_write(slot0).0;
                            }
                            let (c, o) = self.ol_write(slot1 - 4);
                            write += c;
                            other = o;
                        }
                        let slot = self.wq_n as usize % self.wq.len();
                        let t = (time + if job.done < STRIP_FAST { BIN_STRIP_FAST } else { write }).max(self.wq[slot]);
                        let last = if other { self.wq_ol } else { self.wq_last };
                        let w = t.max(last);
                        let done = w + self.held(&mut wburst, w, write);
                        if other {
                            self.wq_ol = done;
                        } else {
                            self.wq_last = done;
                        }
                        self.wq[slot] = done;
                        self.wq_n = self.wq_n.wrapping_add(1);
                        t - time
                    }
                };
                job.done += 1;
                if x == job.r.x1 {
                    job.x = job.r.x0;
                    job.y += 1;
                    if matches!(job.kind, JobKind::Array { .. }) && job.y <= job.r.y1 {
                        time += ARRAY_ROW;
                    }
                } else {
                    job.x += 1;
                }
            }
            self.last_strip = matches!(job.kind, JobKind::Strip { .. });
            self.bin_free = time;
        }
        None
    }

    /// The front end has an object to register in `r`: queue it for the binner.
    fn bin(&mut self, vram: &mut Vram, list: usize, r: Rect, kind: JobKind) {
        let ready = self.now.map_or(0, |t| t * 20);
        if let Some(t) = self.now {
            self.bin_until(vram, t * 20);
        }
        let words = std::mem::take(&mut self.ahead);
        self.job_ids += 1;
        let id = self.job_ids;
        if matches!(kind, JobKind::Strip { .. }) {
            self.part_waiting = true;
            self.part_id = id;
        }
        self.jobs.push_back(Job { list, r, kind, x: r.x0, y: r.y0, done: 0, ready, time: None, words, id });
    }

    /// The front end is about to take a parameter of `n` words at cycle `t` (`control`: not
    /// a vertex parameter): when it can. While the binner works on an object, the front end
    /// takes up to [`AHEAD_WORDS`] past it (the objects it has finished wait for the
    /// binner), and a control parameter waits until no finished object is waiting
    /// (`hil/tests/ta_clip_time`: a header after a second triangle reaches neither
    /// triangle's tiles until the binner has started the second). `hil/tests/ta_list_time`:
    /// a full-screen quad of 64-byte vertices costs 75 cycles more than one of 32-byte
    /// vertices, the half of it the front end could not take ahead; the CPU's stores of
    /// sprites (two lines each) run two sprites further ahead of the binner than quads.
    pub fn fe_room(&mut self, vram: &mut Vram, t: u64, n: usize, control: bool) -> u64 {
        let mut t = t;
        if std::mem::take(&mut self.part_waiting) {
            // A strip's part waits for the write queue to be done with what came before
            // it, and the front end with it ([`PARAM_WRITE`]).
            let hold = loop {
                self.bin_until(vram, t * 20);
                if self.started_id >= self.part_id {
                    break if self.started_id == self.part_id { self.started_before } else { 0 };
                }
                // (Not yet with the binner: is the one before?)
                match self.jobs.iter().find(|j| j.time.is_none()) {
                    Some(j) if j.id < self.part_id => t = t.max(self.finish_front(vram)),
                    _ => break self.wq_last,
                }
            };
            t = t.max(hold.div_ceil(20));
        }
        loop {
            self.bin_until(vram, t * 20);
            if self.jobs.is_empty() {
                // Nothing to be ahead of: the object in hand goes to the binner at once.
                self.ahead = 0;
                break;
            }
            let queued: usize = self.jobs.iter().skip(1).map(|j| j.words).sum();
            if !(control && self.jobs.len() > 1) && queued + self.ahead + n <= AHEAD_WORDS {
                break;
            }
            t = t.max(self.finish_front(vram));
        }
        self.ahead += n;
        t
    }

    /// A parameter that changes the user clip: the binner sees it `CLIP_TAKES` after
    /// the front end has it; the tiles whose turn comes before keep the old one.
    fn clip_changes(&mut self, vram: &mut Vram) {
        match self.now {
            Some(t) => self.bin_until(vram, (t + CLIP_TAKES) * 20),
            None => self.finish(vram),
        }
    }

    /// Register a job's object in one tile, if the user clip lets it; what became of the
    /// tile's entries.
    fn bin_tile(&mut self, vram: &mut Vram, job: &Job, x: u32, y: u32, ti: u32) -> Entry {
        if !self.tile_valid(x, y) {
            return Entry::New;
        }
        let list = job.list;
        match job.kind {
            JobKind::Array { entry, rec_words, .. } => {
                let c = self.cur[list].get(ti as usize).copied().unwrap_or_default();
                let block = self.block_words(list) * 4;
                // Previous entry in this block, if any (none in a tile with no block yet):
                // read and, to merge, written back in its place (as `Vram::load32_32` and
                // `write32_32` reach it). The block starts at `last + 4 - block`.
                if c.started && c.slot + block > c.last + 4 {
                    let prev_addr = c.slot - 4;
                    let prev = self.ol_get(vram, prev_addr);
                    if prev >> 29 == entry >> 29 && (prev ^ entry) & 0x01E0_0000 == 0 {
                        let count = ((prev >> 25) & 0xF) + 1;
                        let pstart = (prev & 0x1F_FFFF) * 4 + self.cfg.param_base;
                        let nstart = (entry & 0x1F_FFFF) * 4 + self.cfg.param_base;
                        if pstart + count * rec_words * 4 == nstart {
                            if count < 16 {
                                self.ol_put(vram, prev_addr, prev + (1 << 25));
                                return if count == 15 { Entry::Filled } else { Entry::Merged };
                            }
                            if !c.out {
                                self.push_entry(vram, list, ti, entry);
                            }
                            return Entry::AfterFull;
                        }
                    }
                }
                if !c.out {
                    self.push_entry(vram, list, ti, entry);
                }
            }
            JobKind::Strip { rects, on, bits, .. } => {
                // The triangles whose boxes hold the tile.
                let mut mask = 0;
                for (t, r) in rects.iter().enumerate() {
                    if on & (0x20 >> t) != 0 && x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1 {
                        mask |= 0x20 >> t;
                    }
                }
                if mask != 0 {
                    self.push_entry(vram, list, ti, mask << 25 | bits);
                }
            }
            JobKind::Set { entry } => self.push_entry(vram, list, ti, entry),
        }
        Entry::New
    }

    fn param(&mut self, vram: &mut Vram, p: &[u32]) {
        let w0 = p[0];
        match (self.input, w0 >> 29) {
            (Input::All, _) | (Input::EndsOnly, 0) => {}
            _ => {
                self.ignored += 1;
                return;
            }
        }
        match w0 >> 29 {
            0 => self.end_of_list(vram),
            1 if !self.verts.is_empty() => self.illegal(vram, false),
            1 => {
                self.clip_changes(vram);
                self.user_rect = Rect {
                    x0: p[4] & 0x3F,
                    y0: p[5] & 0xF,
                    x1: p[6] & 0x3F,
                    y1: p[7] & 0xF,
                };
            }
            4 | 5 => {
                if w0 & (1 << 23) != 0 {
                    self.clip_changes(vram);
                }
                self.global(w0, p)
            }
            2 => self.object_list_set(vram, p),
            7 => self.vertex(vram, p),
            // Reserved (3, 6): the TA takes nothing more until the next list init.
            _ => {
                self.ignored += 1;
                self.input = Input::Nothing;
            }
        }
    }

    /// An illegal parameter, an Object List Set or a User Tile Clip in the middle of a strip
    /// (`ISTERR` bit 4): the strip is dropped, a set ends the open list there and then
    /// (`hil/tests/ta_features`, `st_set_hdr`: its `ISTNRM` bit before the End Of List is
    /// sent; a clip does not, `st_v64_for_32`), and from then on the TA takes only End Of
    /// Lists ([`Input::EndsOnly`]). On the console it is so when the parameter comes right
    /// behind the strip's vertices (in one DMA); sent by itself long after, it is no error
    /// (`st_set`, `st_clip`; and the set is then lost and the vertex before it stored twice):
    /// a race in the TA, not modelled.
    fn illegal(&mut self, vram: &mut Vram, ends_list: bool) {
        self.errors |= 1 << ERR_ILLEGAL;
        self.drop_strip();
        if ends_list {
            self.end_of_list(vram);
        }
        self.input = Input::EndsOnly;
    }

    /// Object List Set (`hil/tests/ta_features`): `p[1]` stored as it is in each tile of the
    /// box `p[4..8]`. Its list type opens a list as a header's does; its own group control
    /// bits set no user clip (`ols_user`: all tiles, user clip mode bits or not; whether a
    /// header's user clip mode before it applies was not measured, and here it does, as to
    /// the TA's other objects). The global clip does not apply: tile (x, y) goes to the block
    /// of tile index y * (tiles across) + x, past the list's tiles too (`ols_clip`). A minimum past its maximum
    /// wraps, x modulo 64 and y modulo 16 (`olsb_1_0_0_0`: x = 1 .. 63, 0). In the middle of
    /// a strip it is an illegal parameter.
    fn object_list_set(&mut self, vram: &mut Vram, p: &[u32]) {
        if !self.verts.is_empty() {
            return self.illegal(vram, true);
        }
        let list = ((p[0] >> 24) & 7) as usize;
        if self.list.is_none() {
            if list > 4 {
                self.ignored += 1;
                return;
            }
            self.open(list);
        }
        let list = self.list.unwrap();
        let (x0, y0, x1, y1) = (p[4] & 0x3F, p[5] & 0xF, p[6] & 0x3F, p[7] & 0xF);
        let kind = JobKind::Set { entry: p[1] };
        if x0 <= x1 && y0 <= y1 {
            self.visits += ((x1 - x0 + 1) * (y1 - y0 + 1)) as u64;
            return self.bin(vram, list, Rect { x0, y0, x1, y1 }, kind);
        }
        // Row by row, each row's tiles in one run or, wrapped, two.
        let rows = (y1.wrapping_sub(y0) & 0xF) + 1;
        for k in 0..rows {
            let y = (y0 + k) & 0xF;
            let runs: &[(u32, u32)] = if x0 <= x1 { &[(x0, x1)] } else { &[(x0, 63), (0, x1)] };
            for &(a, b) in runs {
                self.visits += (b - a + 1) as u64;
                self.bin(vram, list, Rect { x0: a, y0: y, x1: b, y1: y }, kind);
            }
        }
    }

    fn end_of_list(&mut self, vram: &mut Vram) {
        self.finish(vram);
        self.visits += self.cfg.tiles() as u64;
        // With no list open it ends the opaque list, at any time (`hil/tests/ta_dma_time`,
        // `eol`: ISTNRM bit 7 after the list init; `ta_features`, `eol_eol`: after another
        // list's End Of List, its end words written too).
        let l = self.list.take().unwrap_or(LIST_OP);
        self.list_done.push(l);
        self.ol_flush(vram);
        // The end word goes after each tile's last entry, or, in a tile with none this pass,
        // at the start of the block the registers of now give it; only the tiles of the
        // global clip (`ols_clip`: an Object List Set's blocks past them get none). The
        // list's next pass starts each tile afresh (`lc_reopen`).
        for ti in 0..self.cfg.tiles() {
            let at = match self.cur[l].get(ti as usize) {
                Some(c) if c.started => c.slot,
                _ => self.opb_start(l, ti),
            };
            vram.write32_32(at, 0xF000_0000);
        }
        self.cur[l].clear();
    }

    /// A list's first parameter of a pass: its tiles have no blocks yet ([`Cursor`]).
    fn open(&mut self, list: usize) {
        self.list = Some(list);
        self.cur[list].clear();
        self.cur[list].resize(self.cfg.tiles() as usize, Cursor::default());
    }

    /// Forget the vertices of a strip that was not ended.
    fn drop_strip(&mut self) {
        self.verts.clear();
        self.vert_tiles.clear();
        self.strip_done = 0;
    }

    fn global(&mut self, w0: u32, p: &[u32]) {
        let list = ((w0 >> 24) & 7) as usize;
        if self.list.is_none() {
            if list > 4 {
                self.ignored += 1;
                return;
            }
            self.open(list);
        }
        if w0 & (1 << 23) != 0 {
            self.strip_len = [1, 2, 4, 6][((w0 >> 18) & 3) as usize];
            self.user = match (w0 >> 16) & 3 {
                2 => UserClip::Inside,
                3 => UserClip::Outside,
                _ => UserClip::Off,
            };
        }
        let kind = if w0 >> 29 == 5 {
            Kind::Sprite
        } else if matches!(self.list, Some(1 | 3)) {
            Kind::Modvol
        } else {
            Kind::Poly
        };
        if kind == Kind::Modvol {
            // The record keeps the instruction word; the two words after it are
            // stored as zero, whatever the header held (KOS leaves a 1 there).
            self.hdr = Header {
                kind,
                words: [p[1], 0, 0, 0, 0],
                nwords: 3,
                volume: w0 & 0x40 != 0,
                skip: 0,
                ..Default::default()
            };
            self.drop_strip();
            return;
        }
        let mut h = Header {
            kind,
            pcw: w0,
            texture: w0 & 8 != 0,
            offset: w0 & 4 != 0,
            uv16: w0 & 1 != 0,
            volume: w0 & 0x40 != 0,
            shadow: w0 & 0x80 != 0,
            col_type: (w0 >> 4) & 3,
            ..Default::default()
        };
        // Four ISP/TSP instruction word bits come from the control word; Offset
        // only with Texture (fog_vertex: an untextured header with Offset set
        // was stored without it).
        let pcw_bits = if w0 & 8 != 0 { w0 & 0xF } else { w0 & 0xB };
        let isp = (p[1] & !(0xF << 22)) | pcw_bits << 22;
        if kind == Kind::Sprite {
            h.sprite_colours = [p[4], p[5]];
            h.volume = false;
        }
        // The texture control words are stored as 0 in a polygon without texture
        // (`hil/tests/ta_features`, `tv_packed`, `sd_words`; KallistiOS sends 0 there).
        let tcw = |w: u32| if h.texture { w } else { 0 };
        h.words = [isp, p[2], tcw(p[3]), 0, 0];
        h.nwords = 3;
        if h.volume {
            h.words[3] = p[4];
            h.words[4] = tcw(p[5]);
            h.nwords = 5;
        }
        h.skip = match (h.texture, h.offset, h.uv16) {
            (false, _, _) => 1,
            (true, false, false) => 3,
            (true, false, true) => 2,
            (true, true, false) => 4,
            (true, true, true) => 3,
        };
        let fc = |o: usize| [f(p[o]), f(p[o + 1]), f(p[o + 2]), f(p[o + 3])];
        if kind == Kind::Sprite {
        } else if h.col_type == 2 && p.len() >= 16 {
            // Polygon types 2 and 4: the face colours in words 8..16.
            self.face = [fc(8), fc(12)];
        } else if h.col_type == 2 {
            // Polygon type 1: the first face colour in words 4..8.
            self.face[0] = fc(4);
        } else if h.col_type == 1 && h.volume {
            // Floating colour with two volumes has no format of its own: the console takes
            // it as intensity mode 2 (`ta_features`, `tv_float_v8`, `tv_float_tex_v16`).
            h.col_type = 3;
        }
        if h.col_type >= 2 {
            h.face_ch = self.face.map(|c| c.map(channel));
        }
        self.hdr = h;
        self.drop_strip();
    }

    fn vertex(&mut self, vram: &mut Vram, p: &[u32]) {
        if self.list.is_none() || self.hdr.nwords == 0 {
            self.ignored += 1;
            return;
        }
        match self.hdr.kind {
            Kind::Modvol => return self.modvol_vertex(vram, p),
            Kind::Sprite => return self.sprite_vertex(vram, p),
            Kind::Poly => {}
        }
        self.store_vertex(p);
        if p[0] & (1 << 28) != 0 {
            self.finish_strip(vram);
        } else if self.vert_tiles.len() >= 3 && self.vert_tiles.len() - 2 - self.strip_done == self.strip_len as usize {
            // A part is full and the strip goes on: the part is stored and registered now.
            let upto = self.strip_done + self.strip_len as usize;
            let verts = std::mem::take(&mut self.verts);
            let tiles = std::mem::take(&mut self.vert_tiles);
            self.strip(vram, &verts, &tiles, upto);
            self.verts = verts;
            self.vert_tiles = tiles;
        }
    }

    /// Pack a polygon vertex parameter into the words the ISP/TSP parameter
    /// record holds for it, at the end of `verts`: x, y, z, then per volume the UV
    /// (one word for 16-bit, two for 32-bit), the base colour, and the offset
    /// colour when the polygon has one, as the TA stores them: packed ARGB.
    fn store_vertex(&mut self, p: &[u32]) {
        let h = &self.hdr;
        // Written where they are kept: room for the most a vertex has, and the words
        // it does not use dropped at the end.
        let at = self.verts.len();
        self.verts.resize(at + VERTEX_WORDS, 0);
        let out: &mut [u32; VERTEX_WORDS] = (&mut self.verts[at..]).try_into().unwrap();
        out[..3].copy_from_slice(&p[1..4]);
        let mut n = 3;
        let mut push = |w: u32| {
            out[n] = w;
            n += 1;
        };
        if !h.volume {
            // Base and offset colour as the TA stores them: packed ARGB.
            let base = match (h.col_type, h.texture) {
                (0, _) => p[6],
                (1, false) => pack_float(&p[4..8]),
                (1, true) => pack_float(&p[8..12]),
                (_, _) => intensity(h.face_ch[0], f(p[6])),
            };
            if h.texture {
                push(p[4]);
                if !h.uv16 {
                    push(p[5]);
                }
                push(base);
                if h.offset {
                    push(match h.col_type {
                        0 => p[7],
                        1 => pack_float(&p[12..16]),
                        _ => intensity(h.face_ch[1], f(p[7])),
                    });
                }
            } else {
                push(base);
            }
        } else if h.texture {
            // Each volume's UV, base and offset colour; with intensity, the volume's face
            // colour times each of its intensities (`ta_features`, `tv_int_tex`).
            for vol in 0..2 {
                let b = vol * 4;
                let col = |w: u32| if h.col_type >= 2 { intensity(h.face_ch[vol], f(w)) } else { w };
                push(p[4 + b]);
                if !h.uv16 {
                    push(p[5 + b]);
                }
                push(col(p[6 + b]));
                if h.offset {
                    push(col(p[7 + b]));
                }
            }
        } else if h.col_type >= 2 {
            push(intensity(h.face_ch[0], f(p[4])));
            push(intensity(h.face_ch[1], f(p[5])));
        } else {
            push(p[4]);
            push(p[5]);
        }
        self.verts.truncate(at + n);
        self.vert_tiles.push([tile_of(p[1]), tile_of(p[2])]);
    }

    /// A sprite vertex parameter carries all four corners; the record keeps
    /// them as four vertices, with the base and offset colour in the third
    /// and D's z left zero (the CORE derives it).
    fn sprite_vertex(&mut self, vram: &mut Vram, p: &[u32]) {
        let list = self.list.unwrap();
        let h = self.hdr;
        let corner = |i: usize| [tile_of(p[1 + 3 * i]), tile_of(p[2 + 3 * i])];
        let Some(r) = self.tile_rect(&[corner(0), corner(1), corner(2), corner(3)]) else {
            self.ignored += 1;
            return;
        };
        if self.isp_full() {
            return;
        }
        let addr = self.isp_cur;
        let mut a = self.store(vram, addr, &h.words[..h.nwords as usize]);
        let uv = [p[13], p[14], p[15], 0];
        for (i, &uvw) in uv.iter().enumerate() {
            let mut v = [p[1 + 3 * i], p[2 + 3 * i], if i < 3 { p[3 + 3 * i] } else { 0 }, 0, 0, 0];
            let mut n = 3;
            if h.texture {
                v[n] = uvw;
                n += 1;
            }
            let c = if i == 2 { h.sprite_colours } else { [0, 0] };
            v[n] = c[0];
            n += 1;
            if h.texture && h.offset {
                v[n] = c[1];
                n += 1;
            }
            a = self.store(vram, a, &v[..n]);
        }
        self.end_record(a);
        let rec_words = h.nwords + 4 * (3 + h.skip);
        let entry = 0xA000_0000
            | (h.shadow as u32) << 24
            | h.skip << 21
            | (((addr - self.cfg.param_base) >> 2) & 0x1F_FFFF);
        if r.x0 == r.x1 && r.y0 == r.y1 {
            vram.write32_32(addr, h.words[0] | CACHE_BYPASS);
        }
        self.add_arrays(vram, list, r, entry, rec_words, true, 0);
    }

    /// A modifier volume triangle is stored at once and registered in the
    /// tiles of its own bounding box; the volume's last triangle is registered
    /// in every tile of the union box instead.
    fn modvol_vertex(&mut self, vram: &mut Vram, p: &[u32]) {
        let list = self.list.unwrap();
        let last = self.hdr.volume;
        let corner = |i: usize| [tile_of(p[1 + 3 * i]), tile_of(p[2 + 3 * i])];
        let r = self.tile_rect(&[corner(0), corner(1), corner(2)]);
        // A triangle wholly outside the tile clip is not stored at all, unless it
        // ends the volume (modvol_include: two triangles at y = 500 on a 480-line
        // screen are missing from the console's parameters).
        if r.is_none() && !last {
            return;
        }
        if self.isp_full() {
            return;
        }
        let addr = self.isp_cur;
        let mut rec = [0; 12];
        rec[..3].copy_from_slice(&self.hdr.words[..3]);
        rec[3..].copy_from_slice(&p[1..10]);
        let end = self.store(vram, addr, &rec);
        self.end_record(end);
        let entry = 0x8000_0000 | (((addr - self.cfg.param_base) >> 2) & 0x1F_FFFF);
        if let Some(r) = r {
            self.vol = Some(self.vol.map_or(r, |u| u.union(r)));
        }
        // The volume's last triangle goes into every tile any of its
        // triangles touches, so each of those tiles resolves the volume.
        let tiles = if last { self.vol.take() } else { r };
        if let Some(tiles) = tiles {
            self.add_arrays(vram, list, tiles, entry, 12, true, 0);
        }
    }

    /// A triangle-array object in each tile of `r` that survives the user tile clip,
    /// in row-major order: merged into the tile's previous array entry when its
    /// triangles end where this record starts, appended otherwise.
    fn add_arrays(&mut self, vram: &mut Vram, list: usize, r: Rect, entry: u32, rec_words: u32, slow: bool, extra: u32) {
        self.visits += ((r.x1 - r.x0 + 1) * (r.y1 - r.y0 + 1)) as u64;
        self.bin(vram, list, r, JobKind::Array { entry, rec_words, slow, extra });
    }

    /// The tiles around vertices in these tile columns and rows (`tile_of`), within
    /// the global tile clip; `None` if they are all off one side of it.
    fn tile_rect(&self, verts: &[[i32; 2]]) -> Option<Rect> {
        let (mut tx0, mut ty0, mut tx1, mut ty1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &[x, y] in verts {
            tx0 = tx0.min(x);
            tx1 = tx1.max(x);
            ty0 = ty0.min(y);
            ty1 = ty1.max(y);
        }
        let (gx, gy) = (self.cfg.tile_x_max as i64, self.cfg.tile_y_max as i64);
        if tx1 < 0 || ty1 < 0 || tx0 as i64 > gx || ty0 as i64 > gy {
            return None;
        }
        Some(Rect {
            x0: tx0.max(0) as u32,
            y0: ty0.max(0) as u32,
            x1: (tx1 as i64).min(gx) as u32,
            y1: (ty1 as i64).min(gy) as u32,
        })
    }

    fn tile_valid(&self, x: u32, y: u32) -> bool {
        let r = self.user_rect;
        let inside = x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1;
        match self.user {
            UserClip::Off => true,
            UserClip::Inside => inside,
            UserClip::Outside => !inside,
        }
    }

    /// The strip's last vertex is in: store the strip and register it, and keep the
    /// buffers its vertices were in for the next strip's.
    fn finish_strip(&mut self, vram: &mut Vram) {
        let verts = std::mem::take(&mut self.verts);
        let tiles = std::mem::take(&mut self.vert_tiles);
        if tiles.len() < 3 {
            // A strip of fewer than three vertices is an illegal parameter, and nothing more
            // (`hil/tests/ta_features`, `st_v32_for_64`: 32-byte vertices where 64-byte are
            // due make strips of two; the TA goes on with what follows).
            self.ignored += 1;
            if !std::mem::take(&mut self.short_seen) {
                self.errors |= 1 << ERR_ILLEGAL;
            }
        } else {
            self.strip(vram, &verts, &tiles, tiles.len() - 2);
        }
        self.verts = verts;
        self.vert_tiles = tiles;
        self.drop_strip();
    }

    /// `verts` holds the open strip's vertices as stored, `tiles` the tile each is in:
    /// store and register its parts from triangle [`Ta::strip_done`] up to `tris`.
    fn strip(&mut self, vram: &mut Vram, verts: &[u32], tiles: &[[i32; 2]], tris: usize) {
        let list = self.list.unwrap();
        let l = self.strip_len as usize;
        let h = self.hdr;
        let hw = h.nwords;
        let vw = 3 + h.skip * if h.volume { 2 } else { 1 };
        let ctl = (h.shadow as u32) << 24 | h.skip << 21;
        let mut start = self.strip_done;
        self.strip_done = tris;
        while start < tris {
            let cnt = l.min(tris - start);
            // Tile coverage per triangle (the first 0x20 in `on`, the next 0x10 and so
            // on, as in an object's mask) and the box around them all.
            let mut rects = [Rect::default(); 6];
            let mut on = 0u32;
            let mut all = Rect { x0: u32::MAX, y0: u32::MAX, x1: 0, y1: 0 };
            for t in 0..cnt {
                if let Some(r) = self.tile_rect(&tiles[start + t..start + t + 3]) {
                    rects[t] = r;
                    on |= 0x20 >> t;
                    all = all.union(r);
                }
            }
            if on != 0 && !self.isp_full() {
                if cnt != 1 {
                    self.visits += ((all.x1 - all.x0 + 1) * (all.y1 - all.y0 + 1)) as u64;
                }
                let addr = self.isp_cur;
                let a = self.store(vram, addr, &h.words[..hw as usize]);
                // Vertices of this partition; one-triangle partitions at odd
                // positions swap their first two vertices to keep the winding.
                let vw = vw as usize;
                let v = &verts[start * vw..(start + cnt + 2) * vw];
                let end = if l == 1 && start & 1 == 1 {
                    let a = self.store(vram, a, &v[vw..2 * vw]);
                    let a = self.store(vram, a, &v[..vw]);
                    self.store(vram, a, &v[2 * vw..])
                } else {
                    self.store(vram, a, v)
                };
                self.end_record(end);
                let word = ((addr - self.cfg.param_base) >> 2) & 0x1F_FFFF;
                let rec_words = hw + (cnt as u32 + 2) * vw as u32;
                // The words stored beyond a header of 3 and vertices of 4 ([`STORE_WORD`]):
                // a single triangle's.
                let extra = (hw - 3) + (cnt as u32 + 2) * (vw as u32 - 4);
                // The cache bypass goes by the tiles the partition covers before the
                // user clip (z_cmp's full-screen quads clipped to one tile do not get
                // it on the console): one tile. A tile the user clip takes away was
                // counted once for each triangle in it, and still is: then the bypass
                // only with one triangle there (not measured).
                let one = all.x0 == all.x1 && all.y0 == all.y1;
                if one && (on.count_ones() == 1 || self.tile_valid(all.x0, all.y0)) {
                    vram.write32_32(addr, h.words[0] | CACHE_BYPASS);
                }
                if cnt == 1 {
                    // A partition of one triangle is a triangle-array entry also when
                    // the strip ended before Strip_Len: tri_textured's single triangle
                    // under KOS's Strip_Len 2 is one on the console.
                    self.add_arrays(vram, list, all, 0x8000_0000 | ctl | word, rec_words, false, extra);
                } else {
                    // The tiles any triangle touches, in row-major order, each with the
                    // triangles whose boxes hold it: those that reach both its column
                    // and its row (all of them, when there is one tile).
                    self.bin(vram, list, all, JobKind::Strip { rects, on, bits: ctl | word, rec_words });
                }
            }
            start += cnt;
        }
    }

    /// Append an object to a tile's list.
    #[inline]
    fn push_entry(&mut self, vram: &mut Vram, list: usize, ti: u32, entry: u32) {
        let c = self.start(list, ti as usize);
        if c.out {
            return;
        }
        if c.slot == c.last {
            return self.push_linked(vram, list, ti, entry);
        }
        // Room in the block, the usual case.
        self.ol_put(vram, c.slot, entry);
        self.cur[list][ti as usize].slot = c.slot + 4;
    }

    /// `push_entry` when the tile's block is full: link a new one taken from
    /// TA_NEXT_OPB, if one is left, and put the entry there.
    #[inline(never)]
    fn push_linked(&mut self, vram: &mut Vram, list: usize, ti: u32, entry: u32) {
        let size = self.block_words(list) * 4;
        let full = self.cur[list][ti as usize];
        // Descending: the block ends at TA_NEXT_OPB (it starts there ascending).
        self.links += 1;
        let nb = if self.cfg.opb_down { self.next_opb.wrapping_sub(size) } else { self.next_opb };
        self.ol_put(vram, full.slot, 0xE000_0000 | (nb & 0x00FF_FFFC));
        let left = if self.cfg.opb_down {
            self.next_opb.checked_sub(size).is_some_and(|start| start >= self.cfg.ol_limit)
        } else {
            nb.checked_add(size).is_some_and(|end| end <= self.cfg.ol_limit)
        };
        let mut c = Cursor {
            started: true,
            slot: nb,
            last: nb + size - 4,
            out: !left,
            last_job: full.last_job,
        };
        if !left {
            self.check_ol();
            self.cur[list][ti as usize] = c;
            return;
        }
        if self.cfg.opb_down {
            self.next_opb = nb;
        } else {
            self.next_opb += size;
        }
        self.check_ol();
        self.ol_put(vram, c.slot, entry);
        c.slot += 4;
        self.cur[list][ti as usize] = c;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> TaConfig {
        TaConfig {
            isp_base: 0x1000,
            isp_limit: u32::MAX,
            ol_base: 0x8000,
            ol_limit: u32::MAX,
            next_opb_init: 0,
            tile_x_max: 1,
            tile_y_max: 1,
            opb_words: [0; 5],
            opb_down: false,
            param_base: 0,
        }
        .with_regs(0x0001_0001, 0x0000_0001) // 2x2 tiles, opaque OPB of 8 words
    }

    fn ta(vram: &mut Vram) -> Ta {
        let mut c = cfg();
        c.next_opb_init = c.ol_base + 8 * 4 * 4;
        let mut t = Ta::new(c);
        t.list_init(vram);
        t
    }

    /// Opaque, untextured, packed colour triangle: one global and three vertex parameters.
    fn tri(list: u32, strip_code: u32, pts: [(f32, f32); 3]) -> Vec<u32> {
        let mut v = vec![
            4 << 29 | list << 24 | 1 << 23 | strip_code << 18,
            0x1234_0000,
            0x5678,
            0,
            0,
            0,
            0,
            0,
        ];
        for (i, (x, y)) in pts.iter().enumerate() {
            let eos = if i == 2 { 1 << 28 } else { 0 };
            v.extend([
                7 << 29 | eos,
                x.to_bits(),
                y.to_bits(),
                1f32.to_bits(),
                0,
                0,
                0xFF00_FF00 + i as u32,
                0,
            ]);
        }
        v
    }

    #[test]
    fn single_triangle_becomes_an_array_entry_in_each_tile_it_touches() {
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(
            &mut vram,
            &tri(0, 0, [(10.0, 10.0), (50.0, 10.0), (10.0, 50.0)]),
        );
        // Header (3 words) + 3 vertices of 4 words, written at the ISP base.
        // The control word's texture/offset/gouraud/uv16 bits replace ISP bits 25:22.
        assert_eq!(vram.read32_32(0x1000), 0x1034_0000);
        assert_eq!(vram.read32_32(0x1000 + 12), 10f32.to_bits());
        assert_eq!(t.isp_cur, 0x1000 + 15 * 4);
        t.ol_flush(&mut vram); // (held back until the End Of List)
        let entry = 0x8000_0000 | 1 << 21 | 0x1000 >> 2;
        for tile in 0..4 {
            assert_eq!(vram.read32_32(0x8000 + tile * 32), entry, "tile {tile}");
        }
        t.feed(&mut vram, &[0; 8]);
        assert_eq!(vram.read32_32(0x8000 + 4), 0xF000_0000);
    }

    #[test]
    fn parameters_stop_at_the_isp_limit() {
        // hil/tests/isp_overflow on the console: 60-byte records, the limit 256 bytes on.
        let mut vram = Vram::new();
        let mut c = cfg();
        c.next_opb_init = c.ol_base + 8 * 4 * 4;
        c.isp_limit = 0x1000 + 256;
        let mut t = Ta::new(c);
        t.list_init(&mut vram);
        for k in 0..8u32 {
            let (x, y) = (32.0 * (k % 2) as f32, 32.0 * (k / 2 % 2) as f32);
            t.feed(&mut vram, &tri(0, 0, [(x + 8.0, y + 24.0), (x + 8.0, y + 8.0), (x + 24.0, y + 24.0)]));
        }
        t.feed(&mut vram, &[0; 8]);
        // The fifth record (at 0xF0) is stored through the word at the limit, no further.
        assert_eq!(t.isp_cur, 0x1100);
        assert_eq!(vram.read32_32(0x1100), 24f32.to_bits(), "its first vertex's y");
        assert_eq!(vram.read32_32(0x1104), 0, "past the limit");
        assert_eq!(t.errors, 1 << ERR_ISP_FULL);
        // It has its object pointer (tile 0's second); the three after it none.
        let at = |tile: u32, k: u32| vram.read32_32(0x8000 + tile * 32 + 4 * k);
        assert_eq!(at(0, 1) & 0x1F_FFFF, (0x1000 + 4 * 60) >> 2);
        assert_eq!(at(0, 2), 0xF000_0000);
        for tile in 1..4 {
            assert_eq!(at(tile, 0) & 0x1F_FFFF, (0x1000 + tile * 60) >> 2, "tile {tile}");
            assert_eq!(at(tile, 1), 0xF000_0000, "tile {tile}");
        }
    }

    #[test]
    fn consecutive_triangles_merge_and_full_blocks_link() {
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let one = tri(0, 0, [(1.0, 1.0), (9.0, 1.0), (1.0, 9.0)]);
        for _ in 0..9 {
            t.feed(&mut vram, &one);
        }
        t.ol_flush(&mut vram); // (held back until the End Of List)
        // Nine contiguous triangles in tile 0 are one array entry of count 9.
        assert_eq!(
            vram.read32_32(0x8000),
            0x8000_0000 | 8 << 25 | 1 << 21 | 0x1000 >> 2
        );
        // A different stream: triangles that cannot merge fill the 7 slots, then link.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        for k in 0..8 {
            t.feed(&mut vram, &tri(0, 0, [(1.0, 1.0), (9.0, 1.0), (1.0, 9.0)]));
            // A triangle elsewhere in between breaks contiguity in tile 0 only.
            t.feed(
                &mut vram,
                &tri(0, 0, [(40.0, 40.0), (41.0, 40.0), (40.0, 41.0)]),
            );
            let _ = k;
        }
        t.ol_flush(&mut vram); // (held back until the End Of List)
        assert_eq!(
            vram.read32_32(0x8000 + 7 * 4) >> 29,
            7,
            "last slot of the block links"
        );
        assert_eq!(vram.read32_32(0x8000 + 7 * 4) & 0xFF_FFFC, 0x8000 + 4 * 32);
    }

    /// pvr_suite's `opb_overflow` in small: room for two extra blocks, then none.
    #[test]
    fn object_list_memory_runs_out_at_the_limit() {
        let mut vram = Vram::new();
        let mut c = cfg();
        c.next_opb_init = c.ol_base + 8 * 4 * 4;
        let init = c.next_opb_init;
        c.ol_limit = init + 64;
        let mut t = Ta::new(c);
        t.list_init(&mut vram);
        assert_eq!(t.errors, 0, "a block and 32 bytes to spare");
        // Triangles in tile 0 and tile 3 by turns: none merges.
        let a = tri(0, 0, [(1.0, 1.0), (9.0, 1.0), (1.0, 9.0)]);
        let b = tri(0, 0, [(40.0, 40.0), (41.0, 40.0), (40.0, 41.0)]);
        for k in 0..20 {
            t.feed(&mut vram, &a);
            t.feed(&mut vram, &b);
            match k {
                6 => assert_eq!(t.errors, 0, "first blocks full, no extra one yet"),
                7 => {
                    assert_eq!(t.errors, 1 << ERR_OL_FULL, "warned with one block left");
                    t.errors = 0;
                }
                _ => {}
            }
        }
        assert_eq!(t.errors, 0, "once per list init");
        assert_eq!(t.next_opb, init + 64, "TA_NEXT_OPB stays at the limit");
        assert_eq!(t.isp_cur, 0x1000 + 40 * 15 * 4, "the parameters are all stored");
        t.ol_flush(&mut vram); // (held back until the End Of List)
        assert_eq!(vram.read32_32(0x8000 + 28), 0xE000_0000 | init);
        assert_eq!(vram.read32_32(0x8000 + 3 * 32 + 28), 0xE000_0000 | (init + 32));
        // Each tile's extra block is full, and links to the limit for the block it did not get.
        assert_eq!(vram.read32_32(init + 28), 0xE000_0000 | (init + 64));
        assert_eq!(vram.read32_32(init + 32 + 28), 0xE000_0000 | (init + 64));
        t.feed(&mut vram, &[0; 8]);
        assert_eq!(vram.read32_32(init + 64), 0xF000_0000, "the end of list at the limit");
        assert_eq!(vram.read32_32(init + 68), 0);
    }

    /// `OPB_Mode` 1 (JGR: `TA_NEXT_OPB_INIT` = `TA_OL_BASE`, `TA_OL_LIMIT` below it):
    /// extra blocks go downwards, each ending where the one before it starts.
    #[test]
    fn descending_blocks_grow_down_to_the_limit() {
        let mut vram = Vram::new();
        let mut c = cfg().with_regs(0x0001_0001, 1 << 20 | 1);
        assert!(c.opb_down);
        c.next_opb_init = c.ol_base;
        c.ol_limit = c.ol_base - 64;
        let mut t = Ta::new(c);
        t.list_init(&mut vram);
        assert_eq!(t.errors, 0, "a block and 32 bytes to spare");
        let a = tri(0, 0, [(1.0, 1.0), (9.0, 1.0), (1.0, 9.0)]);
        let b = tri(0, 0, [(40.0, 40.0), (41.0, 40.0), (40.0, 41.0)]);
        for _ in 0..12 {
            t.feed(&mut vram, &a);
            t.feed(&mut vram, &b);
        }
        t.ol_flush(&mut vram); // (held back until the End Of List)
        assert_eq!(vram.read32_32(0x8000 + 28), 0xE000_0000 | (0x8000 - 32));
        assert_eq!(vram.read32_32(0x8000 + 3 * 32 + 28), 0xE000_0000 | (0x8000 - 64));
        assert_eq!(t.next_opb, 0x8000 - 64);
        // The extra blocks hold the eighth triangle on: nothing is written over tile 0's block.
        assert_eq!(vram.read32_32(0x8000 - 32) >> 29, 4);
        assert_eq!(vram.read32_32(0x8000) >> 29, 4);
        t.feed(&mut vram, &[0; 8]);
        assert_eq!(vram.read32_32(0x8000 - 32 + 5 * 4), 0xF000_0000);
        assert_eq!(vram.read32_32(0x8000) >> 29, 4, "tile 0's first entry survives the end of list");
    }

    /// `ta_limits` on the console: the limit compared with `TA_NEXT_OPB` as it is written,
    /// once per list init.
    #[test]
    fn limit_writes_warn_once_per_list_init() {
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let next = t.next_opb;
        t.set_ol_limit(next + 64);
        assert_eq!(t.errors, 0, "8-word blocks: a block and 32 bytes is enough");
        t.set_ol_limit(next + 60);
        assert_eq!(t.errors, 1 << ERR_OL_FULL);
        t.errors = 0;
        t.set_ol_limit(next + 0x1000);
        t.set_ol_limit(next);
        assert_eq!(t.errors, 0, "not again before a list init");
        t.list_init(&mut vram);
        assert_eq!(t.errors, 1 << ERR_OL_FULL, "the init compares too");
    }

    #[test]
    fn strip_partitions_and_user_clip() {
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        // A 4-vertex strip with Strip_Len code 3 (6) is one record with a two-triangle mask.
        let mut s = vec![4 << 29 | 1 << 23 | 3 << 18, 0, 0, 0, 0, 0, 0, 0];
        for (i, (x, y)) in [(1.0f32, 1.0f32), (1.0, 40.0), (40.0, 1.0), (40.0, 40.0)]
            .iter()
            .enumerate()
        {
            let eos = if i == 3 { 1 << 28 } else { 0 };
            s.extend([
                7 << 29 | eos,
                x.to_bits(),
                y.to_bits(),
                1f32.to_bits(),
                0,
                0,
                0,
                0,
            ]);
        }
        t.feed(&mut vram, &s);
        t.ol_flush(&mut vram); // (held back until the End Of List)
        assert_eq!(
            vram.read32_32(0x8000),
            0x30 << 25 | 1 << 21 | 0x1000 >> 2,
            "mask T0|T1 in tile 0"
        );
        // User clip inside tile (1,1) only: a polygon in all tiles registers only there.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(&mut vram, &[1 << 29, 0, 0, 0, 1, 1, 1, 1]);
        let mut p = tri(0, 0, [(1.0, 1.0), (60.0, 1.0), (1.0, 60.0)]);
        p[0] |= 2 << 16;
        t.feed(&mut vram, &p);
        t.ol_flush(&mut vram); // (held back until the End Of List)
        assert_eq!(vram.read32_32(0x8000 + 3 * 32) >> 29, 4);
        assert_eq!(vram.read32_32(0x8000), 0, "tile 0 untouched");
        t.feed(&mut vram, &[0; 8]);
        assert_eq!(vram.read32_32(0x8000), 0xF000_0000, "end marker from the End Of List");
        assert_eq!(vram.read32_32(0x8000 + 3 * 32 + 4), 0xF000_0000);
    }

    #[test]
    fn list_init_leaves_the_previous_lists_in_vram() {
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(&mut vram, &tri(0, 0, [(10.0, 10.0), (50.0, 10.0), (10.0, 50.0)]));
        t.feed(&mut vram, &[0; 8]);
        let before: Vec<u32> = (0..32).map(|i| vram.read32_32(0x8000 + 4 * i)).collect();
        t.list_init(&mut vram);
        let after: Vec<u32> = (0..32).map(|i| vram.read32_32(0x8000 + 4 * i)).collect();
        assert_eq!(before, after);
        assert_eq!(t.isp_cur, 0x1000);
    }

    /// A header for two-volume polygons (polygon type 3, or type 4 with intensity: 16
    /// words) with the face colours of `hil/tests/ta_features`: (1.0, 0.2, 0.6, 0.8) and
    /// (0.5, 0.9, 0.3, 0.1).
    fn two_volume_header(obj: u32, col: u32) -> Vec<u32> {
        let mut h = vec![4 << 29 | 1 << 23 | 3 << 18 | 0xC2 | obj | col << 4, 0xE000_0000, 0x2080_001B, 0x0D00_0800, 0x2080_001B, 0x0D00_0900, 0, 0];
        if col == 2 {
            h.extend([1.0f32, 0.2, 0.6, 0.8, 0.5, 0.9, 0.3, 0.1].map(f32::to_bits));
        }
        h
    }

    /// An untextured two-volume vertex (type 9 or 10) in tile 0.
    fn two_volume_vertex(last: bool, a: u32, b: u32) -> [u32; 8] {
        [7 << 29 | (last as u32) << 28, 4f32.to_bits(), 4f32.to_bits(), 1f32.to_bits(), a, b, 0, 0]
    }

    #[test]
    fn untextured_polygons_store_their_texture_words_as_zero() {
        // hil/tests/ta_features, tv_packed and sd_words on the console.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(0, 0);
        for k in 0..3 {
            p.extend(two_volume_vertex(k == 2, 0xFF10_2030, 0x8040_5060));
        }
        t.feed(&mut vram, &p);
        let words: Vec<u32> = (0..5).map(|i| vram.read32_32(0x1000 + 4 * i)).collect();
        assert_eq!(words, [0xE0A0_0000, 0x2080_001B, 0, 0x2080_001B, 0], "a packed two-volume record's words");
        // Textured, they stay.
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(8, 0);
        for k in 0..3 {
            p.extend(two_volume_vertex(k == 2, 0, 0));
            p.extend([0; 8]);
        }
        t.feed(&mut vram, &p);
        assert_eq!((vram.read32_32(0x1008), vram.read32_32(0x1010)), (0x0D00_0800, 0x0D00_0900));
    }

    #[test]
    fn two_volume_intensity_takes_each_volumes_face_colour() {
        // hil/tests/ta_features, tv_int: intensities 0.5 and 0.25 of the two face colours.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(0, 2);
        for k in 0..3 {
            p.extend(two_volume_vertex(k == 2, 0.5f32.to_bits(), 0.25f32.to_bits()));
        }
        t.feed(&mut vram, &p);
        assert_eq!((vram.read32_32(0x1014 + 12), vram.read32_32(0x1014 + 16)), (0xFF19_4C65, 0x7F39_1206));
        // Textured with offset (type 13): base and offset colours of each volume from its
        // own face colour (tv_int_tex: 0.5 and 0.75, then 0.25 and 1.0).
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(8 | 4, 2);
        for k in 0..3 {
            let i = |x: f32| x.to_bits();
            p.extend([7 << 29 | (k == 2) as u32 * (1 << 28), 4f32.to_bits(), 4f32.to_bits(), 1f32.to_bits(), 0x3E00_0000, 0x3F00_0000, i(0.5), i(0.75)]);
            p.extend([0x3E10_0000, 0x3F10_0000, i(0.25), i(1.0), 0, 0, 0, 0]);
        }
        t.feed(&mut vram, &p);
        let v0: Vec<u32> = (0..8).map(|i| vram.read32_32(0x1014 + 12 + 4 * i)).collect();
        assert_eq!(v0, [0x3E00_0000, 0x3F00_0000, 0xFF19_4C65, 0xFF25_7298, 0x3E10_0000, 0x3F10_0000, 0x7F39_1206, 0x7FE5_4B18]);
    }

    #[test]
    fn floating_colour_with_two_volumes_is_intensity_mode_two() {
        // hil/tests/ta_features, tv_float_v8: the face colours kept from an intensity mode 1
        // header, through a packed one, and the vertex's first two words as intensities
        // (0.0625 and 0.125).
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(0, 2);
        for k in 0..3 {
            p.extend(two_volume_vertex(k == 2, 0, 0));
        }
        p.extend(tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]));
        p.extend(two_volume_header(0, 1));
        for k in 0..3 {
            p.extend(two_volume_vertex(k == 2, 0.0625f32.to_bits(), 0.125f32.to_bits()));
        }
        t.feed(&mut vram, &p);
        let rec = 0x1000 + 4 * (20 + 15);
        assert_eq!((vram.read32_32(rec + 20 + 12), vram.read32_32(rec + 20 + 16)), (0xFF03_090C, 0x7F1C_0903));
        assert_eq!(t.face[1], [0.5, 0.9, 0.3, 0.1]);
    }

    #[test]
    fn a_list_opened_again_starts_its_tiles_afresh() {
        // hil/tests/ta_features, lc_reopen: the second pass's End Of List writes over the
        // first pass's entry in tile 0, and tile 1's entry goes to its block's start.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(&mut vram, &tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]));
        t.feed(&mut vram, &[0; 8]);
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8004)), (0x8020_0400, 0xF000_0000));
        t.feed(&mut vram, &tri(0, 0, [(36.0, 4.0), (52.0, 4.0), (36.0, 20.0)]));
        t.feed(&mut vram, &[0; 8]);
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8020)), (0xF000_0000, 0x8020_040F));
        assert_eq!(t.list_done, [0, 0]);
    }

    #[test]
    fn a_tiles_block_is_fixed_by_its_first_entry() {
        // hil/tests/ta_features, lc_move_mid: TA_OL_BASE moved within the list; tile 0
        // goes on in its block, tile 1 and the end words of the untouched tiles go by the
        // new base.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(&mut vram, &tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]));
        t.set_layout(&mut vram, 0x9000, 0x0001_0001, 1);
        let mut p = tri(0, 0, [(36.0, 4.0), (52.0, 4.0), (36.0, 20.0)]);
        p.extend(tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]));
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8004), vram.read32_32(0x8008)), (0x8020_0400, 0x8020_041E, 0xF000_0000));
        assert_eq!((vram.read32_32(0x9020), vram.read32_32(0x9024)), (0x8020_040F, 0xF000_0000));
        assert_eq!((vram.read32_32(0x9040), vram.read32_32(0x9060)), (0xF000_0000, 0xF000_0000));
        assert_ne!(vram.read32_32(0x9000), 0xF000_0000, "tile 0 ended in its own block");
    }

    #[test]
    fn an_end_of_list_with_no_list_open_ends_the_opaque_list() {
        // hil/tests/ta_features, eol_eol: also after another End Of List, with its end
        // words (here over tile 0's entry of the pass before).
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        t.feed(&mut vram, &tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]));
        t.feed(&mut vram, &[0; 8]);
        t.feed(&mut vram, &[0; 8]);
        assert_eq!(t.list_done, [0, 0]);
        assert_eq!(vram.read32_32(0x8000), 0xF000_0000);
    }

    /// An Object List Set (8 words) of `list`, storing `entry` in the box.
    fn ols(list: u32, entry: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> [u32; 8] {
        [2 << 29 | list << 24, entry, 0, 0, x0, y0, x1, y1]
    }

    #[test]
    fn an_object_list_set_stores_its_word_in_each_tile_of_its_box() {
        // hil/tests/ta_features, ols_basic, ols_merge, ols_user: as it is, two arrays that
        // follow on not merged; its own user clip mode bits set no user clip.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = vec![1 << 29, 0, 0, 0, 1, 1, 1, 1];
        p.extend(ols(0, 0x8000_0000, 0, 0, 1, 0));
        p.extend(ols(0, 0x8000_000F, 0, 0, 1, 0));
        p[8] |= 1 << 23 | 2 << 16;
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        for tile in 0..2 {
            let w: Vec<u32> = (0..3).map(|i| vram.read32_32(0x8000 + 32 * tile + 4 * i)).collect();
            assert_eq!(w, [0x8000_0000, 0x8000_000F, 0xF000_0000], "tile {tile}");
        }
        assert_eq!(vram.read32_32(0x8040), 0xF000_0000, "tile 2: none");
        assert_eq!(t.list_done, [0]);
    }

    #[test]
    fn an_object_list_sets_box_is_not_clipped_and_wraps() {
        // hil/tests/ta_features, ols_clip and olsb_1_0_0_0: tile (5, 0) of a 2 x 2 clip
        // goes to the block of tile index 5, which gets no end word; x from 63 wraps to 0.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = ols(0, 0x8000_0005, 5, 0, 5, 0).to_vec();
        p.extend(ols(0, 0x8000_0006, 63, 1, 0, 1));
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!((vram.read32_32(0x8000 + 5 * 32), vram.read32_32(0x8000 + 5 * 32 + 4)), (0x8000_0005, 0));
        assert_eq!(vram.read32_32(0x8000 + (2 + 63) * 32), 0x8000_0006, "(63, 1)");
        assert_eq!((vram.read32_32(0x8000 + 2 * 32), vram.read32_32(0x8000 + 2 * 32 + 4)), (0x8000_0006, 0xF000_0000), "(0, 1)");
        assert_eq!(vram.read32_32(0x8000 + 3 * 32), 0xF000_0000, "(1, 1): not in the box");
    }

    #[test]
    fn an_object_list_set_opens_its_list() {
        // hil/tests/ta_features, ols_opens_tr: the translucent list's End Of List.
        let mut vram = Vram::new();
        let mut c = cfg().with_regs(0x0001_0001, 0x0000_0101);
        c.next_opb_init = c.ol_base + 0x200;
        let mut t = Ta::new(c);
        t.list_init(&mut vram);
        let mut p = ols(2, 0x8000_0001, 0, 0, 0, 0).to_vec();
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!(t.list_done, [2]);
        assert_eq!(vram.read32_32(0x8000 + 4 * 32), 0x8000_0001, "the translucent list's first tile");
    }

    #[test]
    fn in_the_middle_of_a_strip_it_is_an_illegal_parameter() {
        // hil/tests/ta_features, err_mid_strip: ISTERR bit 4, the strip dropped, the list
        // ended then and there.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let s = tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]);
        let mut p = s[..24].to_vec();
        p.extend(ols(0, 0x8000_0001, 0, 0, 0, 0));
        t.feed(&mut vram, &p);
        assert_eq!(t.errors, 1 << ERR_ILLEGAL);
        assert_eq!(t.list_done, [0]);
        assert_eq!(t.isp_cur, 0x1000, "nothing stored");
        assert_eq!(vram.read32_32(0x8000), 0xF000_0000);
    }

    #[test]
    fn tile_entries_are_held_back_until_the_end_of_list() {
        // hil/tests/ta_features, cache_*: 30 entries in distinct tiles, none written; the
        // 31st has the oldest 15 written; the End Of List writes the rest.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let at = |i: u32| 0x8000 + 32 * i;
        for i in 0..30 {
            t.feed(&mut vram, &ols(0, 0x8000_0100 | i, i, 0, i, 0));
        }
        assert!((0..30).all(|i| vram.read32_32(at(i)) == 0), "none written");
        t.feed(&mut vram, &ols(0, 0x8000_011E, 30, 0, 30, 0));
        assert!((0..15).all(|i| vram.read32_32(at(i)) == 0x8000_0100 | i), "the oldest 15");
        assert!((15..31).all(|i| vram.read32_32(at(i)) == 0), "the rest held");
        t.feed(&mut vram, &[0; 8]);
        assert!((0..31).all(|i| vram.read32_32(at(i)) == 0x8000_0100 | i), "all at the End Of List");
        // A merge changes the word held, it does not add one: 31 triangles that follow on
        // in tile 0 are two entries (16 and 15), still held.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        for _ in 0..31 {
            t.feed(&mut vram, &tri(0, 0, [(1.0, 1.0), (9.0, 1.0), (1.0, 9.0)]));
        }
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8004)), (0, 0));
        // A list init drops them.
        t.list_init(&mut vram);
        t.feed(&mut vram, &[0; 8]);
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8004)), (0xF000_0000, 0));
    }

    #[test]
    fn a_list_whose_blocks_are_off_takes_eight_word_blocks() {
        // hil/tests/ta_features, off_tri_100: the opaque list off, the translucent list's
        // blocks from TA_OL_BASE; a triangle in the opaque list goes to 32-byte blocks there.
        let mut vram = Vram::new();
        let mut c = cfg().with_regs(0x0001_0001, 0x0000_0100);
        c.next_opb_init = c.ol_base + 0x200;
        let mut t = Ta::new(c);
        t.list_init(&mut vram);
        let mut p = tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]);
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!(t.list_done, [0]);
        assert_eq!((vram.read32_32(0x8000), vram.read32_32(0x8004)), (0x8020_0400, 0xF000_0000));
        assert_eq!((vram.read32_32(0x8020), vram.read32_32(0x8060)), (0xF000_0000, 0xF000_0000));
    }

    #[test]
    fn a_reserved_parameter_type_stops_the_ta_until_the_list_init() {
        // hil/tests/ta_features, st_type3, st_type6_after: nothing after it, End Of Lists
        // neither.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let tri0 = tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]);
        let mut p = vec![3 << 29, 1, 2, 3, 4, 5, 6, 7];
        p.extend(&tri0);
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!((t.isp_cur, t.list_done.len(), t.errors), (0x1000, 0, 0));
        t.list_init(&mut vram);
        t.feed(&mut vram, &tri0);
        assert_eq!(t.isp_cur, 0x1000 + 60, "taken again after the list init");
    }

    #[test]
    fn after_an_illegal_parameter_only_end_of_lists_are_taken() {
        // hil/tests/ta_features, st_v64_for_32 (a user clip in a strip: the list stays
        // open), st_set_eol (a triangle between two End Of Lists dropped).
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let tri0 = tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]);
        let mut p = tri0[..24].to_vec();
        p.extend([1 << 29, 0, 0, 0, 0, 0, 1, 1]);
        t.feed(&mut vram, &p);
        assert_eq!((t.errors, t.list_done.len()), (1 << ERR_ILLEGAL, 0), "the list stays open");
        let mut p = tri0.clone();
        p.extend([0; 8]);
        p.extend(&tri0);
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!((t.isp_cur, &t.list_done[..]), (0x1000, &[0, 0][..]));
    }

    #[test]
    fn a_strip_of_two_vertices_is_an_illegal_parameter_and_no_more() {
        // hil/tests/ta_features, st_v32_for_64: the TA goes on with what follows.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let tri0 = tri(0, 0, [(4.0, 4.0), (20.0, 4.0), (4.0, 20.0)]);
        let mut p = tri0[..16].to_vec();
        p.extend(&tri0[24..32]);
        t.feed(&mut vram, &p);
        assert_eq!((t.errors, t.isp_cur), (1 << ERR_ILLEGAL, 0x1000));
        t.feed(&mut vram, &tri0);
        assert_eq!(t.isp_cur, 0x1000 + 60);
    }

    #[test]
    fn half_of_a_short_strips_last_vertex_raises_its_error() {
        // hil/tests/ta_features, st_v32_for_64: with 64-byte vertices, the first 32 bytes of
        // one that ends a strip of two raise it; the rest raises nothing more.
        let mut vram = Vram::new();
        let mut t = ta(&mut vram);
        let mut p = two_volume_header(8 | 4, 2);
        p.extend([7 << 29, 4f32.to_bits(), 4f32.to_bits(), 1f32.to_bits(), 0, 0, 0, 0]);
        p.extend([0; 8]);
        t.feed(&mut vram, &p);
        assert_eq!(t.errors, 0);
        t.vertex_half(7 << 29 | 1 << 28);
        assert_eq!(t.errors, 1 << ERR_ILLEGAL);
        t.errors = 0;
        let mut v = vec![7 << 29 | 1 << 28, 4f32.to_bits(), 20f32.to_bits(), 1f32.to_bits(), 0, 0, 0, 0];
        v.extend([0; 8]);
        t.feed(&mut vram, &v);
        assert_eq!(t.errors, 0, "raised once");
        // Not for a vertex that does not end the strip, nor for the strip's third.
        t.vertex_half(7 << 29);
        assert_eq!(t.errors, 0);
        let mut p = vec![7 << 29, 4f32.to_bits(), 4f32.to_bits(), 1f32.to_bits(), 0, 0, 0, 0];
        p.extend([0; 8]);
        p.extend(&p.clone());
        t.feed(&mut vram, &p);
        t.vertex_half(7 << 29 | 1 << 28);
        assert_eq!(t.errors, 0, "a third vertex");
    }
}
