// A sample's ISP coordinates, shared by render.comp and isp_soft.comp so both place it
// the same: (x2, y2) = twice (x, y), the depth origin it steps from and its steps from
// there (isp::isp_origin: with pixel centres off, a tile's first column and row
// step from the tile before); and its column and row in the tile.
#ifndef ISP_SAMP_GLSL
#define ISP_SAMP_GLSL

struct Samp { uint x2, y2, sel; int dx2, dy2; uint col, row; };

Samp make_samp(uint tx, uint ty, uint col, uint row, bool pc) {
    Samp sp;
    sp.x2 = 2u * (tx * 32u + col) + (pc ? 1u : 0u);
    sp.y2 = 2u * (ty * 32u + row) + (pc ? 1u : 0u);
    uint selx = (!pc && col == 0u && tx > 0u) ? 1u : 0u, sely = (!pc && row == 0u && ty > 0u) ? 1u : 0u;
    sp.sel = selx + 2u * sely;
    sp.dx2 = pc ? int(2u * col) : (selx == 1u ? 63 : int(2u * col) - 1);
    sp.dy2 = pc ? int(2u * row) : (sely == 1u ? 63 : int(2u * row) - 1);
    sp.col = col;
    sp.row = row;
    return sp;
}

#endif
