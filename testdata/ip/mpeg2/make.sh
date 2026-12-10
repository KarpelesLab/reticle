#!/bin/sh
# Makes the MPEG-2 decoder's corpus: elementary streams written by
# ffmpeg's mpeg2video encoder, a black box here, and beside each one this
# decoder takes, ffmpeg's decode of every frame in display order as raw
# I420 (`NAME.yuv`), which `tests/ip_mpeg2_dec.rs` compares with.
#
# Run from anywhere: sh testdata/ip/mpeg2/make.sh. Needs ffmpeg. The
# pictures are testsrc2 with noise; the pans crop a moving window out of
# a larger picture so that vectors are long. -bitexact keeps ffmpeg's
# version string out of the streams.
set -eu
cd "$(dirname "$0")"
FF="ffmpeg -v error -y -nostdin"
BX="-fflags +bitexact -flags:v +bitexact -threads 1"

# enc NAME W H FRAMES FILTER [encoder options]
enc() {
    n=$1 w=$2 h=$3 f=$4 vf=$5
    shift 5
    $FF -f lavfi -i "testsrc2=size=${w}x${h}:rate=25" -vf "$vf" -frames:v "$f" \
        $BX -c:v mpeg2video -pix_fmt yuv420p "$@" -f mpeg2video "$n.m2v"
    $FF -i "$n.m2v" -f rawvideo -pix_fmt yuv420p "$n.yuv"
}
NOISE="noise=alls=16:allf=t+u"

# I and P only, a short GOP.
enc ip_64x48       64 48 8  "$NOISE" -g 4 -bf 0 -q:v 4
# B pictures, two between anchors, an open GOP.
enc ipb_64x48      64 48 10 "$NOISE" -g 9 -bf 2 -q:v 5
# The intra VLC table, the alternate scan, a fine quantiser.
enc vlc1_alt_48x32 48 32 7  "$NOISE" -g 6 -bf 2 -q:v 2 -intra_vlc 1 -alternate_scan 1
# The non-linear quantiser scale, ten-bit intra DC, a coarse quantiser.
enc nlq_dc10_48x32 48 32 7  "$NOISE" -g 6 -bf 1 -q:v 12 -qmax 28 -non_linear_quant 1 -intra_dc_precision 2
# Field DCT in frame pictures (frame_pred_frame_dct 0, dct_type per macroblock).
# The content is interlaced -- two fields of a fast pan woven into each
# frame -- so that the encoder chooses field DCT for some macroblocks.
enc ildct_64x48    160 96 7 "$NOISE,crop=64:48:x='min(t*800\,96)':y='min(t*300\,48)',tinterlace=mode=interleave_top,setpts=N/25/TB" -g 6 -bf 2 -q:v 4 -flags +ildct
# Long vectors: a window panning over a larger picture.
enc pan_64x48      160 96 8 "$NOISE,crop=64:48:x='min(t*400\,96)':y='min(t*200\,48)'" -g 8 -bf 2 -q:v 4
# A motion code of +16 read with f > 1 and a residual other than f - 1,
# where its sign changes the vector after the wrap (the test's model
# counts them: one here). Found by trying pans of a larger picture.
enc pan16_64x48    256 160 8 "$NOISE,crop=64:48:x='min(t*300\,192)':y='min(t*150\,112)'" -g 8 -bf 2 -q:v 4
# Sizes that are not whole macroblocks.
enc odd_40x24      40 24 6  "$NOISE" -g 5 -bf 1 -q:v 6
# Downloaded quantiser matrices.
enc matrix_48x32   48 32 6  "$NOISE" -g 6 -bf 1 -q:v 4 \
    -intra_matrix "8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71" \
    -inter_matrix "20,18,19,21,22,24,26,28,17,19,20,22,24,26,28,30,19,20,22,24,26,28,30,32,21,22,24,26,28,30,32,34,22,24,26,28,30,32,34,36,24,26,28,30,32,34,36,38,26,28,30,32,34,36,38,40,28,30,32,34,36,38,40,42"

# What the decoder refuses. Field prediction in frame pictures:
$FF -f lavfi -i "testsrc2=size=64x48:rate=25" -vf "$NOISE" -frames:v 5 $BX \
    -c:v mpeg2video -g 5 -bf 0 -q:v 4 -flags +ildct+ilme -f mpeg2video ilme_64x48.m2v
# MPEG-1 (no sequence extension), and 4:2:2.
$FF -f lavfi -i "testsrc2=size=64x48:rate=25" -vf "$NOISE" -frames:v 3 $BX \
    -c:v mpeg1video -g 3 -bf 0 -q:v 4 -f mpeg1video mpeg1_64x48.m1v
$FF -f lavfi -i "testsrc2=size=64x48:rate=25" -vf "$NOISE" -frames:v 3 $BX \
    -c:v mpeg2video -pix_fmt yuv422p -g 3 -bf 0 -q:v 4 -f mpeg2video yuv422_64x48.m2v
