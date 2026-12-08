Recipes for `examples/framegen`: synthetic renders shaped like games' (`examples/anatomy`
measures a captured frame's makeup), each tile its own experiment. The template frames
come from the game discs and stay in `hil/out`; so do the generated frames.

    framegen hil/out/doa2/frames/frame_1100 hil/gen/small_tex.recipe hil/out/gen/frame_1
    framegen hil/out/jgr/frames/frame_2400  hil/gen/modvol.recipe     hil/out/gen/frame_2
    framegen hil/out/doa2/frames/frame_1100 hil/gen/translucent.recipe hil/out/gen/frame_3
    framegen hil/out/doa2/frames/frame_1100 hil/gen/strips_tpp.recipe hil/out/gen/frame_4

Then on the console, per frame: `make` in hil/tests/frame_replay (FRAME=, NAME=gen_N,
GAME_LINE=) and hil/tools/frame_replay.sh; `hil/tools/texfit_data.py` picks the tile
records up for `examples/texfit`.
