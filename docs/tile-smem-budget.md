# ISP/TSP tile shared-memory budget

One compute workgroup renders one 32x32 tile (1024 pixels, 1024 invocations:
one per pixel). Everything the ISP and TSP need for the tile lives in
workgroup `shared` memory until the final framebuffer write.

**Ceiling: 32 KiB.** That's the most Apple GPUs expose via MoltenVK, and
llvmpipe reports the same 32768-byte limit (Intel Arc reports 64 KiB). Using
llvmpipe locally to enforce the 32 KiB limit gives the same constraint as
macOS without needing a Mac in CI.

The table is mirrored in `crates/accucast-pvr/src/tile_budget.rs`, where a
`const` assertion fails the build if the total exceeds the limit. Keep both
in sync when the shader layout changes.

| Buffer | Per sample | Workgroup (8 rows) | Purpose |
| :--- | ---: | ---: | :--- |
| `isp_depth` | 4 B | 1024 B | f32 depth (1/w) of the visible sample, compared on its top 27 bits (`zkey`) |
| `isp_tag` | 4 B | 1024 B | The visible polygon: index into the frame's polygon records |
| `tsp_accum` | 4 B | 1024 B | Primary ARGB8888 tile accumulation buffer |
| `tsp_accum2` | 4 B | 1024 B | Secondary accumulation buffer (TSP `src_select`/`dst_select`) |
| `span_masks` | — | 32 B | One mask per row: the samples a polygon drew (its spans) |
| `max_fragments` | — | 4 B | Autosort: the most fragments any sample has (blend steps) |
| `staged_entries` | — | 7680 B | 32 list entries' ISP data (edges, flags, box, depth origins) |
| **Total** | | **11 812 B** | under 32 768 B |

As built (2026-12-02, `shaders/render.comp`): a tile is four workgroups of eight
rows. Everything the renderer does inside a tile is per sample or per row (spans,
the resolve's tag runs, span masks, FSAA's pairs), so the parts are independent, and
256-invocation workgroups let an Xe core run several at once (one 1024-invocation
workgroup filled a core at SIMD8 and left nothing to switch to). Walking a list, the
workgroup stages 32 entries' ISP data in shared memory together, so the samples do
not each wait on the same dependent loads. Modifier volumes are evaluated per sample
when needed rather than stored; autosort keeps its per-polygon span masks in a
storage buffer (unbounded per tile) and takes each sample's fragments in (key,
submission) order by search rather than by peeling layers through shared memory;
polygon setup is prepared by the CPU, so no parameter cache is needed.

## Notes and open questions

- **Depth format.** The CLX2 stores depth as a 32-bit float (1/W) but
  compares only the top 19 bits: `zkey` (`crates/accucast-pvr/src/isp.rs`, and the
  shader's copy) drops the low 5 mantissa
  bits (fixtures `z_probe`, `z_cmp`), then maps the rest to an unsigned key
  that orders like IEEE for either sign, so the compare is an integer
  compare with no host-specific float behaviour. The renderer stores the
  full f32 (nothing measured says the hardware keeps fewer bits), so keep
  all 32. The plane value at a pixel is not `Ax + By + C` in f32: it is a
  20-bit value at the tile origin plus truncated x and y steps (see
  `isp_z` in `crates/accucast-pvr/src/isp.rs`), which the shader must
  reproduce integer-for-integer. It does: the CPU prepares the origin value and
  steps per list entry, and the shader sums them as integers (`isp_z`).
- **Tag width.** Hardware tags are narrower than 32 bits. 32 bits is kept for
  alignment and so the shader can carry spare flag bits.
- **Packing `isp_stencil_mv`.** GLSL has no 8-bit `shared` type without
  `GL_EXT_shader_8bit_storage`, which is not in Vulkan 1.2 core for
  workgroup memory. Store it as 256 `uint`s with 4 pixels per word, and use
  atomics or per-pixel ownership to avoid read-modify-write races (each
  invocation owns its own byte, so `atomicAnd`/`atomicOr` on the containing
  word is enough).
- **Headroom.** 3 KiB is left for a per-tile object-list block buffer or
  subgroup scratch space. If the parameter cache needs to grow, the first
  thing to give up is `tsp_accum2`: allocate it only for tiles whose object
  lists use secondary-buffer TSP modes (two pipeline variants).
- **Larger tiles are not an option.** The CLX2 region array is defined in
  32x32 tiles, so the tile size is fixed by the hardware.
